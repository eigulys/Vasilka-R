use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use ort::{
    session::{Session, SessionInputValue},
    value::Tensor,
};
use rusqlite::{OptionalExtension, params};
use rustfft::{FftPlanner, num_complex::Complex64};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokenizers::Tokenizer;
use vasilka_media::PcmSource;

use crate::{
    Catalog, Result, bump, invalid, legacy, now,
    paths::{self, Stamp},
    tags,
};

const RATE: u32 = 48000;
const PREPROCESSOR: &str = "rust-hf-clap-slaney-kaiser5-repeatpad-v1";
const PROTOTYPES: &str = "mean-unit-f32-v1/vasilka-tags-v1";
const VECTORS: &str = "clap-embedding-v1";

#[derive(Clone, Deserialize)]
struct Preprocessor {
    sampling_rate: u32,
    feature_size: usize,
    fft_window_size: usize,
    hop_length: usize,
    max_length_s: usize,
    frequency_min: f64,
    frequency_max: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticProfile {
    Legacy,
    RobustV1,
}

impl SemanticProfile {
    fn configured() -> Result<Self> {
        match std::env::var("VASILKA_SEMANTIC_PROFILE").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("legacy") => Ok(Self::Legacy),
            Ok("robust-v1") => Ok(Self::RobustV1),
            _ => Err(invalid(
                "Unknown VASILKA_SEMANTIC_PROFILE; choose legacy or robust-v1",
            )),
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Legacy => "",
            Self::RobustV1 => ":robust-v1",
        }
    }
}

pub struct ClapModel {
    profile: SemanticProfile,
    pub identity: String,
    audio: Session,
    pre: Preprocessor,
    dimension: usize,
    prototypes: BTreeMap<String, Vec<f32>>,
}

#[derive(Debug, Serialize)]
pub struct ClapOutput {
    pub model: String,
    pub vector: Vec<f32>,
    pub scores: BTreeMap<String, f64>,
    pub accepted: Vec<(String, f64)>,
}

#[derive(Debug, Default, Serialize)]
pub struct ClapReport {
    pub model: String,
    pub analyzed: usize,
    pub silent: usize,
    pub reused: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub errors: Vec<String>,
}

pub fn onnx_runtime() -> Option<PathBuf> {
    std::env::var_os("ORT_DYLIB_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            let exe = std::env::current_exe().ok()?;
            let file = if cfg!(windows) {
                "onnxruntime.dll"
            } else if cfg!(target_os = "macos") {
                "libonnxruntime.dylib"
            } else {
                "libonnxruntime.so"
            };
            let path = exe.parent()?.join("runtime").join(file);
            path.is_file().then_some(path)
        })
}

impl ClapModel {
    pub fn open(
        folder: &Path,
        runtime: Option<&Path>,
        threads: usize,
        cache: &Path,
    ) -> Result<Self> {
        Self::open_profile(
            folder,
            runtime,
            threads,
            cache,
            SemanticProfile::configured()?,
        )
    }

    pub fn open_profile(
        folder: &Path,
        runtime: Option<&Path>,
        threads: usize,
        cache: &Path,
        profile: SemanticProfile,
    ) -> Result<Self> {
        let runtime = runtime
            .map(PathBuf::from)
            .or_else(onnx_runtime)
            .ok_or_else(|| invalid("set ORT_DYLIB_PATH or provide --runtime to use CLAP"))?;
        ort::init_from(runtime)?.with_name("Vasilka CLAP").commit();
        let files = [
            "onnx/audio_model.onnx",
            "onnx/text_model.onnx",
            "config.json",
            "preprocessor_config.json",
            "tokenizer.json",
            "tokenizer_config.json",
        ];
        let mut digest = Sha256::new();
        for name in files {
            let path = folder.join(name);
            let mut file = File::open(&path)
                .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
            digest.update(name.as_bytes());
            digest.update(file.metadata()?.len().to_le_bytes());
            let mut buffer = [0; 65536];
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                digest.update(&buffer[..count]);
            }
        }
        let version = ort::info();
        let fingerprint = format!("{:x}", digest.finalize());
        let identity = format!(
            "clap-onnx-sha256:{fingerprint}:{PREPROCESSOR}:ort-{version}{}",
            profile.suffix()
        );
        let config: serde_json::Value =
            serde_json::from_slice(&fs::read(folder.join("config.json"))?)?;
        if config
            .pointer("/audio_config/enable_fusion")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Err(invalid("CLAP requires an unfused ONNX export"));
        }
        let dimension = config["projection_dim"].as_u64().unwrap_or(512) as usize;
        if !(1..=4096).contains(&dimension) {
            return Err(invalid("invalid CLAP projection dimension"));
        }
        let pre: Preprocessor =
            serde_json::from_slice(&fs::read(folder.join("preprocessor_config.json"))?)?;
        if pre.sampling_rate != RATE
            || pre.feature_size != 64
            || pre.fft_window_size != 1024
            || pre.hop_length != 480
            || pre.max_length_s != 10
            || !pre.frequency_min.is_finite()
            || !pre.frequency_max.is_finite()
            || !(0.0..pre.frequency_max).contains(&pre.frequency_min)
            || pre.frequency_max > f64::from(RATE) / 2.0
        {
            return Err(invalid("unsupported CLAP feature extractor configuration"));
        }
        let threads = threads.clamp(1, 4);
        let audio = session(&folder.join(files[0]), threads)?;
        let valid_audio = audio
            .inputs()
            .iter()
            .all(|i| matches!(i.name(), "input_features" | "is_longer"))
            && audio.inputs().iter().any(|i| i.name() == "input_features")
            && audio.outputs().iter().any(|o| o.name() == "audio_embeds");
        if !valid_audio {
            return Err(invalid("CLAP ONNX audio signature is unsupported"));
        }
        let cache_id = format!("{:x}", Sha256::digest(format!("{identity}:{PROTOTYPES}")));
        let cache_file = cache.join(format!("prototypes-{cache_id}.json"));
        let stored = fs::read(&cache_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, Vec<f32>>>(&bytes).ok());
        let prototypes = if let Some(stored) = stored.filter(|values| {
            values.len() == tags::prompts().count()
                && tags::prompts().all(|(key, _)| {
                    values
                        .get(key)
                        .is_some_and(|vector| valid_vector(vector, dimension))
                })
        }) {
            stored
        } else {
            let mut text = session(&folder.join(files[1]), threads)?;
            if !text
                .inputs()
                .iter()
                .all(|i| matches!(i.name(), "input_ids" | "attention_mask" | "token_type_ids"))
                || !text.inputs().iter().any(|i| i.name() == "input_ids")
                || !text.outputs().iter().any(|o| o.name() == "text_embeds")
            {
                return Err(invalid("CLAP ONNX text signature is unsupported"));
            }
            let tokenizer = Tokenizer::from_file(folder.join("tokenizer.json"))?;
            let mut prototypes = BTreeMap::new();
            for (key, prompts) in tags::prompts() {
                let mut values = vec![0.0; dimension];
                for prompt in prompts {
                    let tokens = tokenizer.encode(prompt.as_str(), true)?;
                    if tokens.len() > 77 || tokens.is_empty() {
                        return Err(invalid("CLAP prompt exceeds tokenizer geometry"));
                    }
                    let mut inputs = Vec::<(String, SessionInputValue<'_>)>::new();
                    for input in text.inputs() {
                        let source = match input.name() {
                            "input_ids" => tokens.get_ids(),
                            "attention_mask" => tokens.get_attention_mask(),
                            _ => tokens.get_type_ids(),
                        };
                        let tensor = Tensor::from_array((
                            [1, tokens.len()],
                            source.iter().map(|&v| i64::from(v)).collect::<Vec<_>>(),
                        ))?;
                        inputs.push((input.name().to_owned(), tensor.into()));
                    }
                    let output = text.run(inputs)?;
                    let (_, embedding) = output["text_embeds"].try_extract_tensor::<f32>()?;
                    add_unit(&mut values, embedding)?;
                }
                normalize(&mut values)?;
                prototypes.insert(key.into(), values);
            }
            fs::create_dir_all(cache)?;
            let mut tmp = tempfile::NamedTempFile::new_in(cache)?;
            tmp.write_all(&serde_json::to_vec(&prototypes)?)?;
            tmp.persist(&cache_file)?;
            prototypes
        };
        let mut model = Self {
            profile,
            identity,
            audio,
            pre,
            dimension,
            prototypes,
        };
        let test: Vec<_> = (0..4800)
            .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / RATE as f32).sin() * 0.1)
            .collect();
        model.window(&test)?;
        Ok(model)
    }

    fn window(&mut self, values: &[f32]) -> Result<Vec<f32>> {
        let (frames, mel) = log_mel(&self.pre, values)?;
        let tensor = Tensor::from_array(([1, 1, frames, self.pre.feature_size], mel))?;
        let mut inputs: Vec<(String, SessionInputValue<'_>)> =
            vec![("input_features".into(), tensor.into())];
        if self.audio.inputs().iter().any(|i| i.name() == "is_longer") {
            inputs.push((
                "is_longer".into(),
                Tensor::from_array(([1, 1], vec![false]))?.into(),
            ));
        }
        let output = self.audio.run(inputs)?;
        let (_shape, samples) = output["audio_embeds"].try_extract_tensor::<f32>()?;
        if !valid_vector(samples, self.dimension) {
            return Err(invalid("invalid CLAP audio embedding"));
        }
        let mut vector = samples.to_vec();
        normalize(&mut vector)?;
        Ok(vector)
    }

    pub fn analyze(&mut self, path: &Path, stop: &dyn Fn() -> bool) -> Result<ClapOutput> {
        self.analyze_range(path, 0, None, stop)
    }

    pub fn analyze_range(
        &mut self,
        path: &Path,
        start: u64,
        end: Option<u64>,
        stop: &dyn Fn() -> bool,
    ) -> Result<ClapOutput> {
        let stamp = Stamp::read(path)?;
        let (samples, rate) = strongest(path, start, end, stop)?;
        let samples = if self.profile == SemanticProfile::RobustV1 {
            robust_signal(samples, rate)
        } else {
            samples
        };
        let window = self.pre.max_length_s * RATE as usize;
        let output_frames =
            (samples.len() as u64 * u64::from(RATE)).div_ceil(u64::from(rate)) as usize;
        let tail = output_frames.saturating_sub(window);
        let resampler = Resampler::new(rate);
        let mut result = vec![0.0; self.dimension];
        for (index, start) in [0, tail / 2, tail].into_iter().enumerate() {
            if index > 0 && (start == 0 || (index == 2 && start == tail / 2)) {
                continue;
            }
            if stop() {
                return Err(invalid("CLAP analysis cancelled"));
            }
            let samples = resampler.window(&samples, start, (start + window).min(output_frames));
            let vector = self.window(&samples)?;
            add_unit(&mut result, &vector)?;
        }
        if Stamp::read(path)? != stamp {
            return Err(invalid("source changed during CLAP analysis"));
        }
        normalize(&mut result)?;
        let scores: BTreeMap<_, _> = self
            .prototypes
            .iter()
            .map(|(key, prototype)| {
                let score = result
                    .iter()
                    .zip(prototype)
                    .map(|(&a, &b)| f64::from(a) * f64::from(b))
                    .sum::<f64>();
                (key.clone(), score.clamp(-1.0, 1.0))
            })
            .collect();
        let mut accepted: Vec<_> = scores
            .iter()
            .map(|(key, score)| (key.clone(), *score))
            .collect();
        accepted.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let best = accepted.first().map_or(-1.0, |(_, score)| *score);
        accepted.truncate(3);
        accepted.retain(|(_, score)| *score >= 0.24 && best - score <= 0.035);
        Ok(ClapOutput {
            model: self.identity.clone(),
            vector: result,
            scores,
            accepted,
        })
    }
}

fn robust_signal(samples: Vec<f32>, rate: u32) -> Vec<f32> {
    let peak = samples
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0_f32, f32::max);
    if peak < 1e-7 {
        return samples;
    }
    let threshold = peak * 10.0_f32.powf(-48.0 / 20.0);
    let Some(first) = samples.iter().position(|sample| sample.abs() >= threshold) else {
        return samples;
    };
    let last = samples
        .iter()
        .rposition(|sample| sample.abs() >= threshold)
        .unwrap();
    let padding = (f64::from(rate) * 0.02).round() as usize;
    let start = first.saturating_sub(padding);
    let end = (last + 1 + padding).min(samples.len());
    let mut processed = Vec::with_capacity(last - first + 1 + padding * 2);
    processed.resize(padding.saturating_sub(first), 0.0);
    processed.extend(
        samples[start..end]
            .iter()
            .map(|sample| (sample / peak).clamp(-1.0, 1.0)),
    );
    processed.resize(last - first + 1 + padding * 2, 0.0);
    processed
}

fn strongest(
    path: &Path,
    start: u64,
    end: Option<u64>,
    stop: &dyn Fn() -> bool,
) -> Result<(Vec<f32>, u32)> {
    let mut source = PcmSource::open(path)?;
    let info = source.info();
    let channels = info.channels.count();
    let max_frames = u64::from(info.sample_rate) * 90;
    let limit = end.map_or(max_frames, |end| end.saturating_sub(start).min(max_frames));
    if limit == 0 || max_frames > 69_120_000 || !(1..=64).contains(&channels) {
        return Err(invalid("unsupported CLAP source geometry"));
    }
    if start != 0 {
        source.seek_stereo(start)?;
    }
    let mut block = vec![0.0; 4096 * channels];
    let mut sums = vec![0.0_f64; channels];
    let mut frames = 0;
    while frames < limit {
        if stop() {
            return Err(invalid("CLAP analysis cancelled"));
        }
        let ask = (limit - frames).min(4096) as usize;
        let read = source.read_interleaved(&mut block[..ask * channels])?;
        if read == 0 {
            break;
        }
        for frame in block[..read * channels].chunks_exact(channels) {
            for (sum, &v) in sums.iter_mut().zip(frame) {
                *sum += f64::from(v).powi(2);
            }
        }
        frames += read as u64;
    }
    if frames == 0 {
        return Err(invalid("empty CLAP source"));
    }
    let channel = sums
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(&a.0)))
        .map_or(0, |(index, _)| index);
    source.seek_stereo(start)?;
    let mut values = Vec::with_capacity(frames as usize);
    while (values.len() as u64) < frames {
        if stop() {
            return Err(invalid("CLAP analysis cancelled"));
        }
        let ask = (frames - values.len() as u64).min(4096) as usize;
        let read = source.read_interleaved(&mut block[..ask * channels])?;
        if read == 0 {
            return Err(invalid("CLAP source truncated between passes"));
        }
        values.extend(
            block[..read * channels]
                .chunks_exact(channels)
                .map(|frame| frame[channel]),
        );
    }
    Ok((values, info.sample_rate))
}

fn session(path: &Path, threads: usize) -> Result<Session> {
    let mut builder = Session::builder()?
        .with_intra_threads(threads)
        .map_err(|error| invalid(error.to_string()))?
        .with_inter_threads(1)
        .map_err(|error| invalid(error.to_string()))?;
    Ok(builder.commit_from_file(path)?)
}

struct Resampler {
    up: i64,
    down: i64,
    half: i64,
    filter: Vec<f32>,
}

impl Resampler {
    fn new(rate: u32) -> Self {
        let (mut a, mut b) = (RATE, rate);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let (up, down) = (i64::from(RATE / a), i64::from(rate / a));
        if up == down {
            return Self {
                up,
                down,
                half: 0,
                filter: vec![1.0],
            };
        }
        let max = up.max(down);
        let half = 10 * max;
        let denominator = bessel(5.0);
        let coefficients: Vec<_> = (-half..=half)
            .map(|lag| {
                let x = std::f64::consts::PI * lag as f64 / max as f64;
                let y = lag as f64 / half as f64;
                let sinc = if lag == 0 { 1.0 } else { x.sin() / x };
                sinc * bessel(5.0 * (1.0 - y * y).max(0.0).sqrt()) / denominator
            })
            .collect();
        let scale = up as f64 / coefficients.iter().sum::<f64>();
        Self {
            up,
            down,
            half,
            filter: coefficients
                .into_iter()
                .map(|v| (v * scale) as f32)
                .collect(),
        }
    }

    fn window(&self, samples: &[f32], start: usize, end: usize) -> Vec<f32> {
        if self.up == self.down {
            return samples[start..end].to_vec();
        }
        (start..end)
            .map(|index| {
                let center = index as i64 * self.down;
                let first = (-(-(center - self.half)).div_euclid(self.up)).max(0);
                let last = ((center + self.half) / self.up).min(samples.len() as i64 - 1);
                (first..=last)
                    .map(|source| {
                        samples[source as usize]
                            * self.filter[(center - source * self.up + self.half) as usize]
                    })
                    .sum()
            })
            .collect()
    }
}

fn bessel(value: f64) -> f64 {
    let (mut total, mut term) = (1.0, 1.0);
    for i in 1..=16 {
        term *= value.powi(2) / (4.0 * f64::from(i).powi(2));
        total += term;
    }
    total
}

fn log_mel(pre: &Preprocessor, samples: &[f32]) -> Result<(usize, Vec<f32>)> {
    let size = pre.fft_window_size;
    let length = pre.max_length_s * RATE as usize;
    if samples.is_empty() || samples.len() > length {
        return Err(invalid("invalid CLAP window length"));
    }
    let repeats = length / samples.len();
    let mut waveform = Vec::with_capacity(length);
    for _ in 0..repeats {
        waveform.extend_from_slice(samples);
    }
    waveform.resize(length, 0.0);
    let hann: Vec<_> = (0..size)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / size as f64).cos())
        .collect();
    let hz_to_mel = |hz: f64| {
        if hz < 1000.0 {
            hz / (200.0 / 3.0)
        } else {
            15.0 + (hz / 1000.0).ln() / (6.4_f64.ln() / 27.0)
        }
    };
    let mel_to_hz = |mel: f64| {
        if mel < 15.0 {
            mel * (200.0 / 3.0)
        } else {
            1000.0 * ((6.4_f64.ln() / 27.0) * (mel - 15.0)).exp()
        }
    };
    let low = hz_to_mel(pre.frequency_min);
    let high = hz_to_mel(pre.frequency_max);
    let edges: Vec<_> = (0..pre.feature_size + 2)
        .map(|i| mel_to_hz(low + (high - low) * i as f64 / (pre.feature_size + 1) as f64))
        .collect();
    let filters: Vec<Vec<_>> = edges
        .windows(3)
        .map(|edge| {
            (0..=size / 2)
                .filter_map(|bin| {
                    let hz = bin as f64 * f64::from(RATE) / size as f64;
                    let slope = ((hz - edge[0]) / (edge[1] - edge[0]))
                        .min((edge[2] - hz) / (edge[2] - edge[1]));
                    (slope > 0.0).then(|| (bin, slope * 2.0 / (edge[2] - edge[0])))
                })
                .collect()
        })
        .collect();
    let frames = length / pre.hop_length + 1;
    let mut result = Vec::with_capacity(frames * pre.feature_size);
    let fft = FftPlanner::new().plan_fft_forward(size);
    let mut bins = vec![Complex64::default(); size];
    let mut scratch = vec![Complex64::default(); fft.get_inplace_scratch_len()];
    let mut power = vec![0.0; size / 2 + 1];
    for frame in 0..frames {
        let start = frame as isize * pre.hop_length as isize - size as isize / 2;
        for (i, (bin, &weight)) in bins.iter_mut().zip(&hann).enumerate() {
            let source = start + i as isize;
            let source = if source < 0 {
                -source
            } else if source >= length as isize {
                2 * length as isize - 2 - source
            } else {
                source
            };
            *bin = Complex64::new(f64::from(waveform[source as usize]) * weight, 0.0);
        }
        fft.process_with_scratch(&mut bins, &mut scratch);
        for (value, bin) in power.iter_mut().zip(&bins) {
            // Transformers' STFT stores a complex64 spectrum before power conversion.
            *value = f64::from(bin.re as f32).powi(2) + f64::from(bin.im as f32).powi(2);
        }
        for filter in &filters {
            let energy = filter.iter().map(|&(i, w)| power[i] * w).sum::<f64>();
            result.push((10.0 * energy.max(1e-10).log10()) as f32);
        }
    }
    Ok((frames, result))
}

fn magnitude(values: &[f32]) -> f64 {
    values
        .iter()
        .map(|&v| f64::from(v).powi(2))
        .sum::<f64>()
        .sqrt()
}

fn valid_vector(values: &[f32], size: usize) -> bool {
    values.len() == size && values.iter().all(|v| v.is_finite()) && magnitude(values) > 1e-12
}

fn normalize(values: &mut [f32]) -> Result<()> {
    let norm = magnitude(values);
    if norm <= 1e-12 || !norm.is_finite() {
        return Err(invalid("CLAP returned an empty or nonfinite vector"));
    }
    for value in values {
        *value = (f64::from(*value) / norm) as f32;
    }
    Ok(())
}

fn add_unit(pool: &mut [f32], value: &[f32]) -> Result<()> {
    if !valid_vector(value, pool.len()) {
        return Err(invalid("invalid CLAP vector dimensions or values"));
    }
    let norm = magnitude(value);
    for (sum, &value) in pool.iter_mut().zip(value) {
        *sum += (f64::from(value) / norm) as f32;
    }
    Ok(())
}

impl Catalog {
    pub fn open_clap(
        &self,
        folder: &Path,
        runtime: Option<&Path>,
        threads: usize,
    ) -> Result<ClapModel> {
        ClapModel::open(
            folder,
            runtime,
            threads,
            &self.path.with_added_extension("clap"),
        )
    }

    pub fn open_clap_profile(
        &self,
        folder: &Path,
        runtime: Option<&Path>,
        threads: usize,
        profile: SemanticProfile,
    ) -> Result<ClapModel> {
        ClapModel::open_profile(
            folder,
            runtime,
            threads,
            &self.path.with_added_extension("clap"),
            profile,
        )
    }

    pub fn classify(
        &self,
        library: Option<i64>,
        model: &mut ClapModel,
        stop: &dyn Fn() -> bool,
    ) -> Result<ClapReport> {
        let mut writer = self.writer()?;
        let signature = format!("{}:{PROTOTYPES}", model.identity);
        let mut report = ClapReport {
            model: model.identity.clone(),
            ..Default::default()
        };
        writer.db.execute(
            "UPDATE jobs SET state='pending' WHERE stage='semantic' AND state='running'",
            [],
        )?;
        let mut cursor = 0;
        loop {
            if stop() {
                report.cancelled = true;
                break;
            }
            let next = {
                let mut stmt=writer.db.prepare_cached(
                    "SELECT a.id,a.generation,a.path,a.size,a.mtime_ns,a.file_identity,d.rms,j.state
                     FROM assets a JOIN descriptors d ON d.asset_id=a.id AND d.generation=a.generation
                     LEFT JOIN jobs j ON j.asset_id=a.id AND j.generation=a.generation AND j.stage='semantic' AND j.signature=?3
                     WHERE a.id>?1 AND NOT a.missing AND EXISTS(
                         SELECT 1 FROM library_assets la JOIN libraries l ON l.id=la.library_id
                         WHERE la.asset_id=a.id AND l.enabled AND NOT la.missing AND NOT la.excluded AND (?2 IS NULL OR la.library_id=?2)
                     ) ORDER BY a.id LIMIT 1",
                )?;
                stmt.query_row(params![cursor, library, signature], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<Vec<u8>>>(5)?,
                        r.get::<_, Option<f64>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                    ))
                })
                .optional()?
            };
            let Some((id, generation, path, size, mtime, identity, rms, state)) = next else {
                break;
            };
            cursor = id;
            if state.as_deref() == Some("ready") {
                report.reused += 1;
                continue;
            }
            writer.db.execute("INSERT INTO jobs(asset_id,generation,stage,signature,state,attempts,updated)
                VALUES (?1,?2,'semantic',?3,'running',1,?4) ON CONFLICT(asset_id,generation,stage,signature)
                DO UPDATE SET state='running',attempts=attempts+1,error=NULL,updated=?4",params![id,generation,signature,now()])?;
            let path = paths::decode(&path);
            let mut run = || -> Result<Option<ClapOutput>> {
                let actual = Stamp::read(&path)?;
                if size != Some(actual.size)
                    || mtime != Some(actual.mtime)
                    || (identity.is_some() && identity != actual.identity)
                {
                    return Err(invalid("source version changed; refresh the library"));
                }
                if rms.is_none_or(|v| v < -100.0) {
                    return Ok(None);
                }
                model.analyze(&path, stop).map(Some)
            };
            let output = run();
            let tx = writer.db.transaction()?;
            let (state, error) = if stop() {
                report.cancelled = true;
                ("pending", None)
            } else {
                match output {
                    Ok(output) => {
                        tx.execute("DELETE FROM asset_tags WHERE asset_id=?1 AND provenance='clap' AND state='automatic'",[id])?;
                        tx.execute(
                            "DELETE FROM features WHERE asset_id=?1 AND version=?2",
                            params![id, VECTORS],
                        )?;
                        if let Some(output) = output {
                            legacy::store_vector(
                                &tx,
                                id,
                                VECTORS,
                                &output.model,
                                &[output.vector.len()],
                                &output.vector,
                            )?;
                            for (tag, score) in output.accepted {
                                tx.execute("INSERT INTO asset_tags VALUES (?1,?2,'clap',?3,'automatic',?4)",params![id,tag,score,generation])?;
                            }
                            report.analyzed += 1;
                        } else {
                            report.silent += 1;
                        }
                        // Only the active model's checkpoint can claim its embedding is current.
                        tx.execute("DELETE FROM jobs WHERE asset_id=?1 AND generation=?2 AND stage='semantic' AND signature<>?3",params![id,generation,signature])?;
                        tags::project_search(&tx, id)?;
                        bump(&tx, "browse")?;
                        bump(&tx, "features")?;
                        ("ready", None)
                    }
                    Err(error) => {
                        report.failed += 1;
                        if report.errors.len() < 32 {
                            report.errors.push(format!("{}: {error}", path.display()));
                        }
                        ("failed", Some(error.to_string()))
                    }
                }
            };
            tx.execute("UPDATE jobs SET state=?4,error=?5,updated=?6 WHERE asset_id=?1 AND generation=?2 AND stage='semantic' AND signature=?3",
                params![id,generation,signature,state,error,now()])?;
            tx.commit()?;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn robust_profile_trims_quiet_edges_and_pads_at_physical_bounds() {
        let signal = vec![0.5, 0.001, -0.25, 0.0, 0.0, 0.0, 0.0, 0.0];
        let result = super::robust_signal(signal, 100);
        assert_eq!(result, &[0.0, 0.0, 1.0, 0.002, -0.5, 0.0, 0.0]);
        assert_eq!(super::robust_signal(vec![0.0; 8], 100), vec![0.0; 8]);
    }
    use super::*;

    #[test]
    fn mel_tensor_matches_hf_slaney_repeatpad_fixture() {
        let pre = Preprocessor {
            sampling_rate: 48000,
            feature_size: 64,
            fft_window_size: 1024,
            hop_length: 480,
            max_length_s: 10,
            frequency_min: 50.0,
            frequency_max: 14000.0,
        };
        let samples: Vec<_> = (0..7253)
            .map(|i| {
                let t = std::f64::consts::TAU * f64::from(i) / 48000.0;
                (0.24 * (440.0 * t).sin() + 0.07 * (1792.0 * t).cos()) as f32
            })
            .collect();
        let (frames, mel) = log_mel(&pre, &samples).unwrap();
        assert_eq!((frames, mel.len()), (1001, 1001 * 64));
        // Values from the Python transformers ClapFeatureExtractor with the local model config.
        for (frame, bin, expected) in [
            (0, 0, 2.25277),
            (0, 7, 12.71828),
            (0, 18, -11.95299),
            (9, 6, 17.89251),
            (15, 21, -12.02279),
            (73, 13, -45.03431),
            (503, 3, -23.98436),
            (995, 18, -59.76258),
            (999, 0, -100.0),
            (1000, 63, -100.0),
        ] {
            assert!(
                (mel[64 * frame + bin] - expected).abs() < 0.003,
                "frame {frame}, bin {bin}"
            );
        }
    }
}
