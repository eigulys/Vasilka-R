use std::{
    io::{self, BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use clap::{Args, ValueEnum};
use vasilka_catalog::{Catalog, IndexOptions, Result, SimilarOptions};

static CANCELLED: AtomicBool = AtomicBool::new(false);

pub fn open(path:Option<PathBuf>)->Catalog {Catalog::new(Catalog::app_path(path))}

fn interruptible() -> Result<()> {
    CANCELLED.store(false, Ordering::Relaxed);
    ctrlc::set_handler(|| CANCELLED.store(true, Ordering::Relaxed))?;
    Ok(())
}

fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

#[derive(Args)]
pub struct Index {
    /// Library directory.
    root: PathBuf,
    #[arg(long)]
    force: bool,
    /// Maximum concurrent analysis tasks, subject to available CPU capacity.
    #[arg(long)]
    workers: Option<usize>,
    /// Prioritize this source after discovery.
    #[arg(long)]
    preferred: Option<PathBuf>,
    #[arg(long, default_value_t = 2048)]
    peak_cache_mib: u64,
    /// Abort a stalled filesystem operation after this many seconds without progress.
    #[arg(long, default_value_t = 120)]
    io_timeout: u64,
    #[arg(long, hide = true)]
    worker_process: bool,
}

pub fn index(catalog: &Catalog, args: Index) -> Result<()> {
    interruptible()?;
    if !args.worker_process && args.io_timeout > 0 {
        return supervise_index(catalog, args);
    }
    let start = Instant::now();
    let last = AtomicU64::new(0);
    if args.worker_process {
        std::thread::spawn(|| {
            let mut line = String::new();
            let _ = io::stdin().read_line(&mut line);
            CANCELLED.store(true, Ordering::Relaxed);
        });
    }
    let heartbeat = || {
        if !args.worker_process {
            return;
        }
        let second = start.elapsed().as_secs() + 1;
        if last.fetch_max(second, Ordering::Relaxed) < second {
            eprintln!("__vasilka_index_heartbeat__");
        }
    };
    heartbeat();
    let options = IndexOptions::default();
    let report = catalog.index(
        &args.root,
        IndexOptions {
            force: args.force,
            workers: args.workers.unwrap_or(options.workers),
            preferred: args.preferred.as_deref(),
            cache_bytes: args.peak_cache_mib.saturating_mul(1024 * 1024),
            stop: &cancelled,
            heartbeat: &heartbeat,
            ..options
        },
    )?;
    print_json(&report, false)?;
    if report.cancelled
        || !report.complete_walk
        || report.failed > 0
        || report.changed_during_read > 0
    {
        return Err(io::Error::other(
            "index finished with unfinished entries; see the report and refresh to retry",
        )
        .into());
    }
    Ok(())
}

fn supervise_index(catalog: &Catalog, args: Index) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--catalog")
        .arg(catalog.path())
        .arg("index")
        .arg(&args.root)
        .arg("--worker-process")
        .arg("--peak-cache-mib")
        .arg(args.peak_cache_mib.to_string());
    if args.force {
        command.arg("--force");
    }
    if let Some(workers) = args.workers {
        command.arg("--workers").arg(workers.to_string());
    }
    if let Some(path) = args.preferred {
        command.arg("--preferred").arg(path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x00004000); // BELOW_NORMAL_PRIORITY_CLASS
    }
    let mut worker = command
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .spawn()?;
    let stderr = worker.stderr.take().expect("index worker stderr");
    let (send, receive) = mpsc::channel();
    let logs = std::thread::spawn(move || {
        for line in BufReader::new(stderr)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let mut activity = Instant::now();
    let mut interrupted = None;
    loop {
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                activity = Instant::now();
                if line != "__vasilka_index_heartbeat__" {
                    eprintln!("{line}");
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if cancelled() && interrupted.is_none() {
            if let Some(mut input) = worker.stdin.take() {
                let _ = input.write_all(b"cancel\n");
            }
            interrupted = Some(Instant::now());
        }
        if interrupted.is_some_and(|time| time.elapsed() >= Duration::from_secs(5))
            || activity.elapsed() >= Duration::from_secs(args.io_timeout)
        {
            let _ = worker.kill();
            worker.wait()?;
            if !cancelled() {
                catalog.mark_library_offline(&args.root)?;
            }
            return Err(io::Error::other(if cancelled() {
                "index cancelled while waiting for filesystem I/O"
            } else {
                "library stopped responding; prior memberships were preserved"
            })
            .into());
        }
    }
    let status = worker.wait()?;
    logs.join()
        .map_err(|_| io::Error::other("index log reader failed"))?;
    if !status.success() {
        return Err(io::Error::other(format!("index worker exited with {status}")).into());
    }
    Ok(())
}

#[derive(Args)]
pub struct Search {
    #[arg(default_value = "")]
    query: String,
    #[arg(long)]
    library: Option<i64>,
    #[arg(long)]
    folder: Option<PathBuf>,
    #[arg(long)]
    include_hidden: bool,
    #[arg(long)]
    include_missing: bool,
    #[arg(long)]
    favorite: Option<bool>,
    #[arg(long, value_enum)]
    class: Option<SampleClass>,
    /// Tag alternatives separated by commas. Repeat to combine groups.
    #[arg(long = "tag")]
    tags: Vec<String>,
    #[arg(long = "exclude-tag")]
    reject_tags: Vec<String>,
    /// Inclusive numeric filter in field:min:max form. Leave either endpoint empty.
    #[arg(long = "range", value_parser = range)]
    ranges: Vec<NumericRange>,
    #[arg(long, default_value_t = 30)]
    limit: usize,
    #[arg(long, default_value_t = 0)]
    after_id: i64,
    #[arg(long, conflicts_with = "text")]
    json: bool,
    #[arg(long)]
    text: bool,
    /// Rank the search results against an audio file.
    #[arg(long)]
    similar: Option<PathBuf>,
}

type NumericRange = (String, (Option<f64>, Option<f64>));

fn range(text: &str) -> std::result::Result<NumericRange, String> {
    let parts: Vec<_> = text.split(':').collect();
    let [field, min, max] = parts.as_slice() else {
        return Err("expected field:min:max".into());
    };
    let parse = |value: &str| {
        if value.is_empty() {
            Ok(None)
        } else {
            value.parse::<f64>().map(Some).map_err(|e| e.to_string())
        }
    };
    Ok(((*field).into(), (parse(min)?, parse(max)?)))
}

#[derive(Clone, Copy, ValueEnum)]
enum SampleClass {
    Loop,
    OneShot,
}

impl SampleClass {
    fn value(self) -> &'static str {
        match self {
            Self::Loop => "loop",
            Self::OneShot => "one-shot",
        }
    }
}

pub fn search(catalog: &Catalog, args: Search) -> Result<()> {
    let mut query = vasilka_catalog::Search {
        text: args.query,
        library: args.library,
        folder: args.folder,
        include_hidden: args.include_hidden,
        include_missing: args.include_missing,
        favorite: args.favorite,
        sample_class: args.class.map(|class| class.value().into()),
        tag_groups: args
            .tags
            .iter()
            .map(|g| g.split(',').map(str::to_owned).collect())
            .collect(),
        reject_tags: args.reject_tags,
        ranges: args.ranges.into_iter().collect(),
        limit: args.limit,
        after_id: args.after_id,
        sort: None,
    };
    if let Some(path) = args.similar {
        interruptible()?;
        let mut report = catalog.similar(SimilarOptions {
            path: &path,
            start: 0,
            end: None,
            library: query.library,
            stop: &cancelled,
        })?;
        report.rerank([50.0; 5]);
        let mut rows = Vec::new();
        for item in report.matches {
            if rows.len() == args.limit {
                break;
            }
            if let Some(row) = catalog.search_asset(&query, item.id)? {
                let mut value = serde_json::to_value(row)?;
                value["similarity"] = serde_json::json!(item.similarity);
                rows.push(value);
            }
        }
        return print_json(&rows, true);
    }
    query.limit = args.limit;
    let rows = catalog.search(&query)?;
    if args.json || !args.text {
        return print_json(&rows, true);
    }
    for row in rows {
        println!("{}\t{}\t{}", row.id, row.state, row.path);
    }
    Ok(())
}

#[derive(Args)]
pub struct Similar {
    file: Option<PathBuf>,
    #[arg(long, conflicts_with = "file", required_unless_present = "file")]
    id: Option<i64>,
    #[arg(long, default_value_t = 0)]
    start_frame: u64,
    #[arg(long)]
    end_frame: Option<u64>,
    #[arg(long)]
    library: Option<i64>,
    /// Overall, spectrum, timbre, pitch and amplitude weights in that order.
    #[arg(long, value_delimiter=',', num_args=5, default_values_t=[50.0;5])]
    weights: Vec<f64>,
    #[arg(long, default_value_t = 20)]
    limit: usize,
}

pub fn similar(catalog: &Catalog, args: Similar) -> Result<()> {
    interruptible()?;
    let file = match (args.file, args.id) {
        (Some(path), _) => path,
        (_, Some(id)) => catalog.asset_path(id)?,
        _ => return Err(io::Error::other("a file or asset ID is required").into()),
    };
    let weights: [f64; 5] = args
        .weights
        .try_into()
        .map_err(|_| io::Error::other("five weights are required"))?;
    if weights
        .iter()
        .any(|w| !w.is_finite() || !(0.0..=100.0).contains(w))
    {
        return Err(io::Error::other("weights must be between 0 and 100").into());
    }
    let mut result = catalog.similar(SimilarOptions {
        path: &file,
        start: args.start_frame,
        end: args.end_frame,
        library: args.library,
        stop: &cancelled,
    })?;
    result.rerank(weights);
    result.matches.truncate(args.limit);
    print_json(&result, true)
}

pub fn check(catalog: &Catalog) -> Result<()> {
    let report = catalog.diagnostics()?;
    print_json(&report, true)?;
    if report.integrity != "ok" || report.foreign_key_errors != 0 {
        return Err(io::Error::other("catalog integrity check failed").into());
    }
    Ok(())
}

#[derive(Args)]
pub struct ImportPython {
    source: PathBuf,
    #[arg(long)]
    dry_run: bool,
    /// Explicit old=new root mapping. Repeat for multiple roots.
    #[arg(long,value_parser=remap)]
    remap: Vec<(PathBuf, PathBuf)>,
}

fn remap(text: &str) -> std::result::Result<(PathBuf, PathBuf), String> {
    text.split_once('=')
        .filter(|(old, new)| !old.is_empty() && !new.is_empty())
        .map(|(old, new)| (old.into(), new.into()))
        .ok_or_else(|| "expected old=new".into())
}

pub fn import(catalog: &Catalog, args: ImportPython) -> Result<()> {
    print_json(
        &catalog.import_python(
            &args.source,
            &vasilka_catalog::ImportOptions {
                dry_run: args.dry_run,
                remaps: args.remap,
            },
        )?,
        true,
    )
}

#[derive(Args)]
pub struct Peaks {
    id: i64,
    #[arg(long, default_value_t = 0)]
    level: usize,
    #[arg(long, default_value_t = 0)]
    first_bin: u64,
    #[arg(long, default_value_t = 256)]
    bins: u64,
}

pub fn peaks(catalog: &Catalog, args: Peaks) -> Result<()> {
    let tile = catalog.peak_tile(args.id, args.level, args.first_bin, args.bins)?;
    println!("{}", serde_json::to_string(&tile)?);
    Ok(())
}

#[derive(Args)]
pub struct Tag {
    id: i64,
    #[arg(value_enum, requires = "tag")]
    action: Option<TagAction>,
    #[arg(requires = "action")]
    tag: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum TagAction {
    Add,
    Reject,
    Clear,
}

pub fn tag(catalog: &Catalog, args: Tag) -> Result<()> {
    if let (Some(action), Some(tag)) = (args.action, args.tag) {
        catalog.set_tag(
            args.id,
            &tag,
            match action {
                TagAction::Add => Some(true),
                TagAction::Reject => Some(false),
                TagAction::Clear => None,
            },
        )?;
    }
    print_json(&catalog.tags(args.id)?, true)
}

#[derive(Args)]
pub struct AssetUser {
    id: i64,
    #[arg(long)]
    favorite: Option<bool>,
    #[arg(long)]
    hidden: Option<bool>,
    #[arg(long, value_enum)]
    class: Option<SampleClass>,
    #[arg(long)]
    bpm: Option<f64>,
    #[arg(long)]
    midi: Option<f64>,
    #[arg(long)]
    reset_overrides: bool,
}

pub fn asset_user(catalog: &Catalog, args: AssetUser) -> Result<()> {
    if args.reset_overrides {
        catalog.reset_overrides(args.id)?;
    }
    catalog.set_user(
        args.id,
        args.favorite,
        args.hidden,
        args.class.map(SampleClass::value),
        args.bpm,
        args.midi,
    )
}

#[derive(Args)]
pub struct Exclusion {
    root: PathBuf,
    prefix: PathBuf,
    #[arg(long)]
    restore: bool,
}

pub fn exclusion(catalog: &Catalog, args: Exclusion) -> Result<()> {
    catalog.set_exclusion(&args.root, &args.prefix, !args.restore)
}

#[derive(Args)]
struct Model {
    /// Folder containing the local ONNX audio and text pair and tokenizer files.
    #[arg(long)]
    model: Option<PathBuf>,
    /// Local ONNX Runtime library. Defaults to ORT_DYLIB_PATH.
    #[arg(long)]
    runtime: Option<PathBuf>,
    #[arg(long, default_value_t = 2)]
    threads: usize,
}

#[derive(Args)]
pub struct ClapCheck {
    #[command(flatten)]
    model: Model,
    file: Option<PathBuf>,
}

pub fn clap_check(catalog: &Catalog, args: ClapCheck) -> Result<()> {
    interruptible()?;
    let mut model = catalog.open_clap(
        &args.model.model.unwrap_or(vasilka_catalog::bundle::root()?.join(vasilka_catalog::bundle::FOLDER)),
        args.model.runtime.as_deref(),
        args.model.threads,
    )?;
    if let Some(path) = args.file {
        return print_json(&model.analyze(&path, &cancelled)?, true);
    }
    print_json(
        &serde_json::json!({"model":model.identity,"validated":true}),
        true,
    )
}

#[derive(Args)]
pub struct Classify {
    #[command(flatten)]
    model: Model,
    #[arg(long)]
    library: Option<i64>,
}

pub fn classify(catalog: &Catalog, args: Classify) -> Result<()> {
    interruptible()?;
    let mut model = catalog.open_clap(
        &args.model.model.unwrap_or(vasilka_catalog::bundle::root()?.join(vasilka_catalog::bundle::FOLDER)),
        args.model.runtime.as_deref(),
        args.model.threads,
    )?;
    let report = catalog.classify(args.library, &mut model, &cancelled)?;
    print_json(&report, true)?;
    if report.failed > 0 || report.cancelled {
        return Err(io::Error::other(
            "semantic analysis has unfinished entries; see the report and retry",
        )
        .into());
    }
    Ok(())
}

fn print_json(value: &impl serde::Serialize, pretty: bool) -> Result<()> {
    let json = if pretty {
        serde_json::to_string_pretty(value)?
    } else {
        serde_json::to_string(value)?
    };
    println!("{json}");
    Ok(())
}
