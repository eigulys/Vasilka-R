mod catalog;
mod device;
mod loopback;
mod playback;

use std::{error::Error, io, num::NonZeroU32, path::PathBuf, process::ExitCode};

use clap::{Args, Parser, Subcommand};
use vasilka_engine::audition;
use vasilka_media::{MediaInfo, PcmSource};

use playback::{Mode, Playback, print_stats};

#[derive(Parser)]
#[command(version, about = "Vasilka sample catalog and audio diagnostics")]
struct Cli {
    /// Path to a local Rust catalog. Defaults to .local/catalog-rust.sqlite.
    #[arg(long, global = true)]
    catalog: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Index or refresh a library in place.
    Index(catalog::Index),
    /// Search active library assets using filename, path and effective tags.
    Search(catalog::Search),
    /// Compare a file or selected source-frame range with existing catalog features.
    Similar(catalog::Similar),
    /// Validate and run a local unfused CLAP ONNX model.
    ClapCheck(catalog::ClapCheck),
    /// Repair the pinned CLAP model in this Windows package (requires internet for missing files).
    #[cfg(windows)]
    ClapRepair,
    /// Resume optional local semantic classification for indexed assets.
    Classify(catalog::Classify),
    /// Check the catalog schema, integrity, coverage and resumable jobs.
    CatalogCheck,
    /// Update FL Studio metadata for indexed samples without decoding audio.
    RefreshFlProjects,
    /// Import a read-only Python v4 catalog into an empty Rust catalog.
    ImportPython(catalog::ImportPython),
    /// Return a tile of signed waveform extrema.
    Peaks(catalog::Peaks),
    /// Inspect tag provenance or persist a manual assignment or rejection.
    Tag(catalog::Tag),
    /// Change the catalog's user metadata for an asset.
    AssetUser(catalog::AssetUser),
    /// Exclude or restore a library subtree.
    Exclusion(catalog::Exclusion),
    /// Read source audio metadata.
    Probe { file: PathBuf },
    /// Stream PCM through a deterministic simulated device.
    Simulate {
        #[command(flatten)]
        audio: AudioArgs,
        /// Output sample rate. Defaults to the source sample rate.
        #[arg(long)]
        output_rate: Option<NonZeroU32>,
    },
    /// List audio devices and their default formats without starting a stream.
    AudioCheck,
    /// Report codecs and optional offline runtime configuration without opening audio.
    Doctor,
    /// Exercise a persistent output session on the host device.
    TransportCheck(device::session::SessionArgs),
    /// Play a file through a native output device and report callback diagnostics.
    Play {
        #[command(flatten)]
        audio: AudioArgs,
        #[command(flatten)]
        device: device::DeviceArgs,
    },
}

#[derive(Args)]
struct AudioArgs {
    file: PathBuf,
    /// First source frame to play, zero-based.
    #[arg(long, default_value_t = 0)]
    start_frame: u64,
    /// Exclusive end of playback. Defaults to EOF.
    #[arg(long)]
    end_frame: Option<u64>,
    /// Decode from disk during playback or preconvert into bounded RAM.
    #[arg(long, value_enum, default_value = "stream")]
    mode: Mode,
}

impl AudioArgs {
    fn playback(&self, source: PcmSource, rate: NonZeroU32) -> Result<Playback, Box<dyn Error>> {
        Playback::new(source, self.start_frame, self.end_frame, rate, self.mode)
    }
}

fn main() -> ExitCode {
    if let Err(error) = run(Cli::parse()) {
        eprintln!("vasilka: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run(cli: Cli) -> Result<(), Box<dyn Error + Send + Sync>> {
    let catalog = || catalog::open(cli.catalog.clone());
    let Some(command)=cli.command else {return launch_desktop(cli.catalog);};
    match command {
        Command::Index(args) => catalog::index(&catalog(), args)?,
        Command::Search(args) => catalog::search(&catalog(), args)?,
        Command::Similar(args) => catalog::similar(&catalog(), args)?,
        Command::ClapCheck(args) => catalog::clap_check(&catalog(), args)?,
        #[cfg(windows)]
        Command::ClapRepair => {
            use vasilka_catalog::bundle;
            let root=bundle::root()?;
            bundle::repair(&root,&|file,n,total|{eprintln!("{file} · {n}/{total}");true},
                |stage|catalog().open_clap(stage,Some(&root.join("runtime/onnxruntime.dll")),2).map(drop))?;
            println!("Bundled CLAP verified");
        }
        Command::Classify(args) => catalog::classify(&catalog(), args)?,
        Command::RefreshFlProjects => {
            let db = catalog();
            db.initialize()?;
            let count = db.refresh_fl_projects(true, &|| false, &|_,_,_| {})?;
            println!("{count} FL Studio samples updated");
        }
        Command::CatalogCheck => catalog::check(&catalog())?,
        Command::ImportPython(args) => catalog::import(&catalog(), args)?,
        Command::Peaks(args) => catalog::peaks(&catalog(), args)?,
        Command::Tag(args) => catalog::tag(&catalog(), args)?,
        Command::AssetUser(args) => catalog::asset_user(&catalog(), args)?,
        Command::Exclusion(args) => catalog::exclusion(&catalog(), args)?,
        Command::Probe { file } => print_media(PcmSource::open(&file)?.info()),
        Command::Simulate { audio, output_rate } => {
            simulate(&audio, output_rate).map_err(audio_error)?
        }
        Command::AudioCheck => device::audio_check().map_err(audio_error)?,
        Command::Doctor => doctor(&catalog())?,
        Command::TransportCheck(args) => device::session::run(args).map_err(audio_error)?,
        Command::Play { audio, device } => device::play(&audio, device).map_err(audio_error)?,
    }
    Ok(())
}

fn launch_desktop(catalog:Option<PathBuf>)->vasilka_catalog::Result<()> {
    let exe=std::env::current_exe()?.with_file_name(if cfg!(windows){"vasilka-desktop.exe"}else{"vasilka-desktop"});
    if !exe.is_file() {return Err(io::Error::other("Build or install vasilka-desktop alongside the CLI").into());}
    let mut command=std::process::Command::new(exe);
    if let Some(path)=catalog {command.arg("--catalog").arg(path);}
    command.spawn()?;
    Ok(())
}

fn audio_error(error: Box<dyn Error>) -> io::Error {
    io::Error::other(error.to_string())
}

pub(crate) fn print_media(info: MediaInfo) {
    println!("source_rate_hz = {}", info.sample_rate);
    println!("source_channels = {}", info.channels.count());
    if let Some(bits) = info.bits_per_sample {
        println!("bits_per_sample = {bits}");
    }
    if let Some(frames) = info.frames {
        println!("source_frames = {frames}");
    }
}

fn simulate(audio: &AudioArgs, output_rate: Option<NonZeroU32>) -> Result<(), Box<dyn Error>> {
    let source = PcmSource::open(&audio.file)?;
    let info = source.info();
    let rate = output_rate
        .or_else(|| NonZeroU32::new(info.sample_rate))
        .ok_or_else(|| io::Error::other("zero output rate"))?;
    let mut playback = audio.playback(source, rate)?;
    let (mut feed, mut output, mut spans) = audition(48, 16, 1, 1);
    let mut device_buffer = [[0.0; 2]; 513];
    let mut span_count = 0;
    let mut peak = 0.0_f32;
    let mut checksum = 0xcbf29ce484222325_u64;

    for size in [63, 256, 513, 128].into_iter().cycle() {
        playback.fill(&mut feed)?;
        output.render(&mut device_buffer[..size]);
        while let Ok(span) = spans.pop() {
            let start = (span.device_frame - (output.stats().device_frames - size as u64)) as usize;
            for frame in &device_buffer[start..start + span.frames] {
                for sample in frame {
                    peak = peak.max(sample.abs());
                    checksum = (checksum ^ sample.to_bits() as u64).wrapping_mul(0x100000001b3);
                }
            }
            span_count += 1;
        }
        if output.ended() {
            break;
        }
    }

    print_media(info);
    println!("backend = simulated");
    println!("mode = {:?}", audio.mode);
    println!("output_rate_hz = {rate}");
    print_stats(output.stats());
    println!("scheduled_spans = {span_count}");
    println!("peak = {peak}");
    println!("pcm_checksum = {checksum:016x}");
    Ok(())
}

fn doctor(catalog: &vasilka_catalog::Catalog) -> vasilka_catalog::Result<()> {
    let binary = |variable: &str, fallback: &str| {
        let value=vasilka_media::ffmpeg_program(variable,fallback);
        let direct = PathBuf::from(&value);
        let path = if direct.components().count() > 1 {
            direct.is_file().then_some(direct.clone())
        } else {
            std::env::var_os("PATH")
                .into_iter()
                .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
                .map(|folder| folder.join(&value))
                .map(|path| {
                    if cfg!(windows) && path.extension().is_none() {
                        path.with_extension("exe")
                    } else {
                        path
                    }
                })
                .find(|path| path.is_file())
        };
        path.or_else(|| direct.is_file().then_some(direct))
    };
    let report = serde_json::json!({
        "version":env!("CARGO_PKG_VERSION"),"platform":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "catalog":catalog.path(),"catalog_exists":catalog.path().is_file(),
        "native_codecs":["WAV","AIFF","FLAC","MP3","MP2","AAC","Vorbis","ALAC","ADPCM","CAF","Matroska"],
        "ffmpeg":binary("VASILKA_FFMPEG","ffmpeg"),"ffprobe":binary("VASILKA_FFPROBE","ffprobe"),
        "clap_model":vasilka_catalog::bundle::root()?.join(vasilka_catalog::bundle::FOLDER),
        "onnx_runtime":vasilka_catalog::onnx_runtime().filter(|path|path.is_file()),
        "audio_host":cpal::default_host().id().name(),
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
