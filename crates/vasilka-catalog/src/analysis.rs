use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, Write},
    path::Path,
    sync::OnceLock,
};

use rustfft::{FftPlanner, num_complex::Complex32};
use serde::Serialize;
use sha2::{Digest, Sha256};
use vasilka_media::{PcmSource, WaveMarkers, wave_markers};

use crate::{
    Result, invalid,
    peaks::{Artifact, Builder},
};

pub const VERSION: &str = "rust-16k-mel-mfcc-chroma-envelope-v1";
pub const DIMS: [usize; 5] = [6, 128, 26, 12, 64];
pub const HASH_VERSION: &str = "sha256-v1";
const RATE: u32 = 16000;
const LIMIT: u64 = 90;
const FFT: usize = 1024;
const HOP: usize = 512;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Descriptors {
    pub frames: u64,
    pub peak: f64,
    pub rms: f64,
    pub crest: f64,
    pub brightness: f64,
    pub harmonicity: Option<f64>,
    pub noisiness: f64,
    pub flatness: f64,
    pub frequency: Option<f64>,
    pub midi: Option<f64>,
    pub cents: Option<f64>,
    pub pitch_confidence: Option<f64>,
    pub pitch_source: Option<&'static str>,
    pub bpm: Option<f64>,
    pub bpm_confidence: Option<f64>,
    pub bpm_source: Option<&'static str>,
    pub class: &'static str,
    pub class_source: &'static str,
    pub stated_bpm: Option<f64>,
    pub stated_midi: Option<i32>,
    pub pitch_class: Option<i32>,
    pub detected_bpm: Option<f64>,
    pub detected_midi: Option<f64>,
}

pub struct Media {
    pub frames: u64,
    pub rate: u32,
    pub channels: usize,
    pub layout: String,
    pub bits: Option<u32>,
    pub codec: String,
    pub decoder: &'static str,
    pub delay: Option<u32>,
    pub padding: Option<u32>,
    pub markers: WaveMarkers,
}

pub struct Analysis {
    pub media: Media,
    pub dsp: Descriptors,
    pub vectors: Vec<f32>,
    pub artifact: Option<Artifact>,
    pub pcm_hash: Option<String>,
}

pub struct Input<'a> {
    pub path: &'a Path,
    pub cache: &'a Path,
    pub peak_key: Option<(i64, i64, u64)>,
    pub start: u64,
    pub end: Option<u64>,
    pub stop: &'a (dyn Fn() -> bool + Sync),
}

pub fn analyze(input: Input<'_>) -> Result<Analysis> {
    let mut source = PcmSource::open(input.path)?;
    let info = source.info();
    let codec = source.codec().to_owned();
    let decoder = source.decoder();
    let (delay, padding) = source.gapless_trim();
    let channels = info.channels.count();
    let rate = info.sample_rate;
    if !(1..=64).contains(&channels) || !(1000..=768000).contains(&rate) {
        return Err(invalid("unsupported source channel count or rate"));
    }
    if input.end.is_some_and(|end| end <= input.start) {
        return Err(invalid("empty analysis range"));
    }
    let physical = input.peak_key.is_some();
    let mut markers = if input.start == 0 && input.end.is_none() {
        wave_markers(input.path)?
    } else {
        WaveMarkers::default()
    };
    if input.start > 0 {
        source.seek_stereo(input.start)?;
    }
    let max = if physical {
        u64::MAX
    } else {
        u64::from(rate) * LIMIT
    };
    let end = input.end.map_or(max, |end| (end - input.start).min(max));
    let mut peak = input
        .peak_key
        .map(|(_, _, cap)| Builder::new(input.cache, rate, channels, cap))
        .transpose()?;
    let mut digest = Sha256::new();
    digest.update(rate.to_le_bytes());
    digest.update(format!("{:?}", info.channels).as_bytes());
    let mut block = vec![0.0; 4096 * channels];
    let mut decimator = Decimator::new(rate, channels, input.cache)?;
    let mut frames = 0;
    let mut strength = vec![0.0; channels];
    let mut maximum = 0.0_f64;
    let limit = u64::from(rate) * LIMIT;
    while frames < end {
        if (input.stop)() {
            return Err(invalid("analysis cancelled"));
        }
        let ask = (end - frames).min(4096) as usize;
        let read = source.read_interleaved(&mut block[..ask * channels])?;
        if read == 0 {
            break;
        }
        let samples = &block[..read * channels];
        if let Some(peak) = &mut peak {
            peak.push(samples)?;
        }
        if physical {
            for value in samples {
                digest.update(value.to_le_bytes());
            }
        }
        let analysis = limit.saturating_sub(frames).min(read as u64) as usize;
        for frame in samples[..analysis * channels].chunks_exact(channels) {
            for (sum, &sample) in strength.iter_mut().zip(frame) {
                let sample = f64::from(sample);
                *sum += sample * sample;
                maximum = maximum.max(sample.abs());
            }
            decimator.push(frame)?;
        }
        frames += read as u64;
    }
    if frames == 0 {
        return Err(invalid("audio contains no frames in the requested range"));
    }
    if input.end.is_some() && end < max && frames < end {
        return Err(invalid("analysis range extends beyond EOF"));
    }
    let analyzed = frames.min(limit);
    let channel = strength
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(&a.0)))
        .map_or(0, |(channel, _)| channel);
    let mono = decimator.finish(channel)?;
    let mut dsp = Descriptors {
        frames: analyzed,
        peak: db(maximum),
        rms: db((strength.iter().sum::<f64>() / (analyzed as f64 * channels as f64)).sqrt()),
        ..Default::default()
    };
    dsp.crest = dsp.peak - dsp.rms;
    markers.forward_loop = markers.forward_loop.filter(|&(_, end)| end <= frames);
    markers.cues.retain(|cue| cue.frame <= frames);
    let mut vectors = describe(&mono, dsp.rms, &mut dsp, input.stop)?;
    hints(input.path, &markers, &mut dsp);
    vectors[5] = (dsp.bpm.unwrap_or(0.0) / 250.0) as f32;
    digest.update(frames.to_le_bytes());
    let artifact = match (peak, input.peak_key) {
        (Some(builder), Some((id, generation, _))) => Some(builder.finish(id, generation)?),
        _ => None,
    };
    Ok(Analysis {
        media: Media {
            frames,
            rate,
            channels,
            layout: format!("{:?}", info.channels),
            bits: info.bits_per_sample,
            codec,
            decoder,
            delay,
            padding,
            markers,
        },
        dsp,
        vectors,
        artifact,
        pcm_hash: physical.then(|| format!("{:x}", digest.finalize())),
    })
}

pub fn file_hash(path: &Path, stop: &dyn Fn() -> bool) -> Result<String> {
    let mut file = File::open(path)?;
    let mut buffer = [0; 64 * 1024];
    let mut digest = Sha256::new();
    loop {
        if stop() {
            return Err(invalid("hash cancelled"));
        }
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        digest.update(&buffer[..size]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

struct Decimator {
    output: BufWriter<File>,
    average: Vec<f64>,
    count: u32,
    phase: u32,
    source_rate: u32,
}

impl Decimator {
    fn new(source_rate: u32, channels: usize, cache: &Path) -> Result<Self> {
        Ok(Self {
            output: BufWriter::with_capacity(64 * 1024, tempfile::tempfile_in(cache)?),
            average: vec![0.0; channels],
            count: 0,
            phase: 0,
            source_rate,
        })
    }

    fn push(&mut self, frame: &[f32]) -> Result<()> {
        for (sum, &sample) in self.average.iter_mut().zip(frame) {
            *sum += f64::from(sample);
        }
        self.count += 1;
        self.phase += RATE;
        if self.phase >= self.source_rate {
            for sum in &self.average {
                self.output
                    .write_all(&((*sum / f64::from(self.count)) as f32).to_le_bytes())?;
            }
            self.phase -= self.source_rate;
            while self.phase >= self.source_rate {
                for &sample in frame {
                    self.output.write_all(&sample.to_le_bytes())?;
                }
                self.phase -= self.source_rate;
            }
            self.count = 0;
            self.average.fill(0.0);
        }
        Ok(())
    }

    fn finish(mut self, channel: usize) -> Result<Vec<f32>> {
        if self.count > 0 {
            for sum in &self.average {
                self.output
                    .write_all(&((*sum / f64::from(self.count)) as f32).to_le_bytes())?;
            }
        }
        self.output.flush()?;
        let mut file = self.output.into_inner()?;
        file.rewind()?;
        let mut input = BufReader::with_capacity(64 * 1024, file);
        let mut samples = Vec::new();
        let frame_size = self.average.len() * 4;
        let mut frame = vec![0; frame_size];
        let offset = channel * 4;
        if frame_size == 4 {
            let mut bytes = Vec::new();
            input.read_to_end(&mut bytes)?;
            samples.extend(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes),
            );
        } else {
            let total = input.get_ref().metadata()?.len() / frame_size as u64;
            samples.reserve(total as usize);
            for _ in 0..total {
                input.read_exact(&mut frame)?;
                samples.push(f32::from_le_bytes(frame[offset..offset + 4].try_into()?));
            }
        }
        Ok(samples)
    }
}

fn db(amplitude: f64) -> f64 {
    20.0 * amplitude.max(1e-8).log10()
}

fn describe(
    samples: &[f32],
    rms: f64,
    dsp: &mut Descriptors,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<f32>> {
    let mut mel_mean = [0.0; 64];
    let mut mel_sq = [0.0; 64];
    let mut mfcc_mean = [0.0; 13];
    let mut mfcc_sq = [0.0; 13];
    let mut chroma = [0.0; 12];
    let mut energy = Vec::new();
    let mut flux = Vec::new();
    let mut previous = [0.0_f64; 64];
    let mut average_brightness = 0.0;
    let mut average_flatness = 0.0;
    let mut active_frames = 0.0_f64;
    let mut count = 0.0;
    let mut planner = FftPlanner::new();
    let fft = planner.plan_fft_forward(FFT);
    let mut bins = vec![Complex32::default(); FFT];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let plan = spectral_plan();
    for (index, window) in samples.chunks(HOP).enumerate() {
        if index % 16 == 0 && stop() {
            return Err(invalid("analysis cancelled"));
        }
        let start = index * HOP;
        let extent = &samples[start..(start + FFT).min(samples.len())];
        bins.fill(Complex32::default());
        for ((bin, &sample), &weight) in bins.iter_mut().zip(extent).zip(&plan.hann) {
            bin.re = sample * weight;
        }
        fft.process_with_scratch(&mut bins, &mut scratch);
        let mut bands = [0.0; 64];
        let mut sum = 0.0;
        let mut weighted = 0.0;
        let mut logsum = 0.0;
        let mut floored_sum = 0.0;
        for (bin, value) in bins.iter().take(FFT / 2 + 1).enumerate().skip(1) {
            let magnitude = f64::from(value.norm());
            let power = magnitude * magnitude;
            sum += power;
            weighted += power * bin as f64;
            let floored = power.max(1e-16);
            logsum += floored.ln();
            floored_sum += floored;
            let (left, weight) = plan.mel[bin];
            if left >= 0 {
                bands[left as usize] += power * (1.0 - weight);
            }
            if left < 63 {
                bands[(left + 1) as usize] += power * weight;
            }
            if let Some(note) = plan.chroma[bin] {
                chroma[note] += power;
            }
        }
        if sum > 1e-12 {
            active_frames += 1.0;
            average_brightness += weighted / sum / (FFT / 2) as f64;
            average_flatness +=
                (logsum / (FFT / 2) as f64).exp() / (floored_sum / (FFT / 2) as f64);
        }
        for value in &mut bands {
            *value = (*value / sum.max(1e-16)).sqrt();
        }
        flux.push(
            bands
                .iter()
                .zip(previous)
                .map(|(&a, b)| (a - b).max(0.0))
                .sum::<f64>(),
        );
        previous = bands;
        for ((mean, sq), band) in mel_mean.iter_mut().zip(&mut mel_sq).zip(bands) {
            *mean += band;
            *sq += band * band;
        }
        for ((mean, sq), dct) in mfcc_mean.iter_mut().zip(&mut mfcc_sq).zip(&plan.dct) {
            let value = bands
                .iter()
                .zip(dct)
                .map(|(band, weight)| band.ln_1p() * weight)
                .sum::<f64>();
            *mean += value;
            *sq += value * value;
        }
        energy.push(
            (window.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / window.len() as f64)
                .sqrt(),
        );
        count += 1.0;
    }
    dsp.brightness = (100.0 * average_brightness / active_frames.max(1.0)).clamp(0.0, 100.0);
    dsp.flatness = (average_flatness / active_frames.max(1.0)).clamp(0.0, 1.0);
    dsp.noisiness = 100.0 * dsp.flatness.sqrt();
    if rms >= -100.0 {
        let (frequency, confidence) = pitch(samples, &energy);
        dsp.harmonicity = Some(confidence * 100.0);
        dsp.pitch_confidence = Some(confidence);
        dsp.frequency = frequency;
        if let Some(frequency) = frequency {
            let midi = 69.0 + 12.0 * (frequency / 440.0).log2();
            dsp.midi = Some(midi);
            dsp.cents = Some(100.0 * (midi - midi.round()));
            dsp.pitch_class = Some((midi.round() as i32).rem_euclid(12));
            dsp.pitch_source = Some("audio");
        }
        (dsp.bpm, dsp.bpm_confidence) = estimate_tempo(&flux, &energy);
        dsp.bpm_source = dsp.bpm.map(|_| "audio-autocorrelation");
    }
    let mut features = Vec::with_capacity(DIMS.iter().sum());
    features.extend(
        [
            dsp.brightness / 100.0,
            dsp.flatness,
            ((rms + 100.0) / 100.0).clamp(0.0, 2.0),
            (dsp.crest / 60.0).min(2.0),
            dsp.harmonicity.unwrap_or(0.0) / 100.0,
            dsp.bpm.unwrap_or(0.0) / 250.0,
        ]
        .map(|v| v as f32),
    );
    append_stats(&mut features, &mel_mean, &mel_sq, count);
    append_stats(&mut features, &mfcc_mean, &mfcc_sq, count);
    let top = chroma.iter().copied().fold(0.0, f64::max).max(1e-16);
    features.extend(chroma.map(|value| (value / top).sqrt() as f32));
    append_envelope(&mut features, &energy);
    append_envelope(&mut features, &flux);
    Ok(features)
}

struct SpectralPlan {
    hann: [f32; FFT],
    mel: [(i32, f64); FFT / 2 + 1],
    chroma: [Option<usize>; FFT / 2 + 1],
    dct: [[f64; 64]; 13],
}

fn spectral_plan() -> &'static SpectralPlan {
    static PLAN: OnceLock<SpectralPlan> = OnceLock::new();
    PLAN.get_or_init(|| {
        let mel = |hz: f64| (1.0 + hz / 700.0).ln();
        let max_mel = mel(f64::from(RATE) / 2.0);
        SpectralPlan {
            hann: std::array::from_fn(|i| {
                (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (FFT - 1) as f64).cos()) as f32
            }),
            mel: std::array::from_fn(|i| {
                let index = (mel(i as f64 * f64::from(RATE) / FFT as f64) * 65.0 / max_mel - 1.0)
                    .min(63.99999);
                (index.floor() as i32, index.fract().rem_euclid(1.0))
            }),
            chroma: std::array::from_fn(|i| {
                let f = i as f64 * f64::from(RATE) / FFT as f64;
                (f >= 45.0).then(|| {
                    ((69.0 + 12.0 * (f / 440.0).log2()).round() as i32).rem_euclid(12) as usize
                })
            }),
            dct: std::array::from_fn(|k| {
                std::array::from_fn(|i| {
                    ((i as f64 + 0.5) * k as f64 * std::f64::consts::PI / 64.0).cos() / 8.0
                })
            }),
        }
    })
}

fn append_stats(result: &mut Vec<f32>, mean: &[f64], sq: &[f64], count: f64) {
    result.extend(mean.iter().map(|x| (x / count) as f32));
    result.extend(
        mean.iter()
            .zip(sq)
            .map(|(m, s)| (s / count - (m / count).powi(2)).max(0.0).sqrt() as f32),
    );
}

fn append_envelope(result: &mut Vec<f32>, contour: &[f64]) {
    let max = contour.iter().copied().fold(0.0, f64::max).max(1e-16);
    for bin in 0..32 {
        let lo = bin * contour.len() / 32;
        let hi = ((bin + 1) * contour.len()).div_ceil(32);
        result.push((contour[lo..hi].iter().sum::<f64>() / (hi - lo) as f64 / max) as f32);
    }
}

fn pitch(samples: &[f32], energy: &[f64]) -> (Option<f64>, f64) {
    let strongest = energy
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(i, _)| i * HOP);
    let size = samples.len().min(4096);
    let start = strongest.saturating_sub(size / 2).min(samples.len() - size);
    let chunk = &samples[start..start + size];
    let mean = chunk.iter().map(|&v| f64::from(v)).sum::<f64>() / size as f64;
    let normalized: Vec<_> = chunk.iter().map(|&v| f64::from(v) - mean).collect();
    let min_lag = 12;
    let max_lag = (RATE as usize / 40).min(size / 3);
    if max_lag <= min_lag + 2 {
        return (None, 0.0);
    }
    let mut correlations = vec![0.0; max_lag + 1];
    for (lag, correlation) in correlations.iter_mut().enumerate().skip(min_lag - 1) {
        let (mut aa, mut bb, mut ab) = (0.0, 0.0, 0.0);
        for (&a, &b) in normalized.iter().zip(&normalized[lag..]) {
            aa += a * a;
            bb += b * b;
            ab += a * b;
        }
        *correlation = ab / (aa * bb).sqrt().max(1e-20);
    }
    let peaks = (min_lag..max_lag).filter(|&i| {
        correlations[i] >= correlations[i - 1] && correlations[i] > correlations[i + 1]
    });
    let best = peaks
        .clone()
        .map(|i| correlations[i])
        .fold(0.0, f64::max)
        .clamp(0.0, 1.0);
    let Some(lag) = peaks
        .into_iter()
        .find(|&i| correlations[i] >= (best * 0.93).max(0.68))
    else {
        return (None, best);
    };
    let (left, center, right) = (
        correlations[lag - 1],
        correlations[lag],
        correlations[lag + 1],
    );
    let refined =
        lag as f64 + (0.5 * (right - left) / (2.0 * center - left - right)).clamp(-0.5, 0.5);
    (Some(f64::from(RATE) / refined), center.clamp(0.0, 1.0))
}

fn estimate_tempo(flux: &[f64], energy: &[f64]) -> (Option<f64>, Option<f64>) {
    let mean_level = energy.iter().sum::<f64>() / energy.len() as f64;
    let deviation = (energy
        .iter()
        .map(|value| (value - mean_level).powi(2))
        .sum::<f64>()
        / energy.len() as f64)
        .sqrt();
    if mean_level <= 1e-8 || deviation / mean_level <= 0.1 {
        return (None, Some(0.0));
    }
    let rate = f64::from(RATE) / HOP as f64;
    let mut onset: Vec<_> = flux
        .iter()
        .enumerate()
        .map(|(i, &flux)| {
            if i == 0 {
                return 0.0;
            }
            flux * 0.35 + (energy[i] - energy[i - 1]).max(0.0)
        })
        .collect();
    if onset.len() < (rate * 1.5) as usize {
        return (None, None);
    }
    let mean = onset.iter().sum::<f64>() / onset.len() as f64;
    for value in &mut onset {
        *value = (*value - mean).max(0.0);
    }
    let min = (60.0 * rate / 250.0).floor() as usize;
    let max = ((60.0 * rate / 50.0).ceil() as usize).min(onset.len() / 2);
    let correlations: Vec<_> = (0..=max + 1)
        .map(|lag| {
            let (mut aa, mut bb, mut ab) = (0.0, 0.0, 0.0);
            for (&a, &b) in onset.iter().zip(&onset[lag..]) {
                aa += a * a;
                bb += b * b;
                ab += a * b;
            }
            ab / (aa * bb).sqrt().max(1e-12)
        })
        .collect();
    let peaks = (min..=max).filter(|&i| {
        correlations[i] >= correlations[i - 1] && correlations[i] > correlations[i + 1]
    });
    let best = peaks.clone().map(|i| correlations[i]).fold(0.0, f64::max);
    let interval = onset_interval(energy, rate);
    let lag = interval
        .and_then(|interval| {
            peaks
                .clone()
                .filter(|&i| (i as f64 / interval - 1.0).abs() < 0.15 && correlations[i] >= 0.15)
                .max_by(|&a, &b| correlations[a].total_cmp(&correlations[b]))
        })
        .or_else(|| {
            peaks
                .into_iter()
                .find(|&i| correlations[i] >= (best * 0.92).max(0.15))
        });
    let confidence = lag.map_or(best, |i| correlations[i]);
    let bpm = lag
        .map(|lag| {
            let (left, center, right) = (
                correlations[lag - 1],
                correlations[lag],
                correlations[lag + 1],
            );
            let refined = lag as f64
                + (0.5 * (right - left) / (2.0 * center - left - right)).clamp(-0.5, 0.5);
            60.0 * rate / refined
        })
        .filter(|bpm| (50.0..=250.0).contains(bpm));
    (bpm, Some(confidence))
}

fn onset_interval(energy: &[f64], rate: f64) -> Option<f64> {
    let rising: Vec<_> = energy.windows(2).map(|p| (p[1] - p[0]).max(0.0)).collect();
    let threshold = rising.iter().copied().fold(0.0, f64::max) * 0.20;
    if threshold < 1e-8 {
        return None;
    }
    let mut peaks = Vec::<usize>::new();
    for (i, p) in rising.windows(3).enumerate() {
        let i = i + 1;
        if p[1] < threshold || p[1] < p[0] || p[1] <= p[2] {
            continue;
        }
        if let Some(last) = peaks.last_mut()
            && ((i - *last) as f64) < rate * 0.1
        {
            if rising[i] > rising[*last] {
                *last = i;
            }
        } else {
            peaks.push(i);
        }
    }
    let mut gaps: Vec<_> = peaks.windows(2).map(|p| (p[1] - p[0]) as f64).collect();
    if gaps.len() < 3 {
        return None;
    }
    gaps.sort_by(f64::total_cmp);
    let median = gaps[gaps.len() / 2];
    let similar = gaps
        .iter()
        .filter(|&&gap| (gap / median - 1.0).abs() < 0.15)
        .count();
    ((rate * 60.0 / 250.0..=rate * 60.0 / 50.0).contains(&median) && similar * 4 >= gaps.len() * 3)
        .then_some(median)
}

fn named_bpm(text: &str) -> Option<f64> {
    static BPM: OnceLock<regex::Regex> = OnceLock::new();
    BPM.get_or_init(|| regex::Regex::new(r"(?i)(?:^|[^\pL\d])(\d{2,3}(?:\.\d+)?)\s*bpm(?:$|[^\pL])|(?:^|[^\pL])bpm[ _-]*(\d{2,3}(?:\.\d+)?)(?:$|[^\pL\d])").expect("BPM pattern"))
        .captures(text).and_then(|c| c.get(1).or_else(|| c.get(2))).and_then(|m| m.as_str().parse::<f64>().ok())
        .filter(|v| (20.0..=400.0).contains(v))
}

pub fn folder_bpm(path: &Path, root: &Path) -> Option<f64> {
    path.parent()
        .into_iter()
        .flat_map(Path::ancestors)
        .take_while(|dir| dir.starts_with(root))
        .filter_map(Path::file_name)
        .find_map(|name| named_bpm(&name.to_string_lossy()))
}

pub fn hints(path: &Path, markers: &WaveMarkers, dsp: &mut Descriptors) {
    static CLASS: OnceLock<regex::Regex> = OnceLock::new();
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    dsp.stated_bpm = named_bpm(&stem);
    dsp.detected_bpm = dsp.bpm;
    dsp.detected_midi = dsp.midi;
    let one_shot = CLASS
        .get_or_init(|| {
            regex::Regex::new(
                r"(?i)(?:^|[^\pL])(?:one[ _-]?shot|one[ _-]?hit|single[ _-]?hit)(?:$|[^\pL])",
            )
            .expect("one-shot pattern")
        })
        .is_match(&stem);
    (dsp.class, dsp.class_source) = if markers.forward_loop.is_some() {
        ("loop", "embedded-loop")
    } else if one_shot {
        ("one-shot", "filename")
    } else if dsp.stated_bpm.is_some() {
        ("loop", "filename")
    } else if dsp.bpm.is_some() && dsp.bpm_confidence.unwrap_or_default() > 0.25 {
        ("loop", "audio-autocorrelation")
    } else {
        ("one-shot", "default")
    };
    if dsp.class == "loop" {
        if let Some(value) = dsp.stated_bpm {
            dsp.bpm = Some(value);
            dsp.bpm_source = Some("filename");
        }
    } else {
        dsp.bpm = None;
        dsp.bpm_source = None;
        if one_shot {
            dsp.bpm_confidence = None;
        }
    }
    if let Some((pitch_class, midi)) = filename_pitch(&stem) {
        dsp.pitch_class = Some(pitch_class);
        dsp.stated_midi = midi;
        dsp.midi = dsp.stated_midi.map(f64::from);
        dsp.pitch_source = Some(if dsp.midi.is_some() {
            "filename-midi"
        } else {
            "filename-key"
        });
    } else if let Some(midi) = markers.unity_midi {
        dsp.midi = Some(f64::from(midi));
        dsp.pitch_class = Some(midi as i32 % 12);
        dsp.pitch_source = Some("embedded-unity");
    }
}

struct NotePatterns {
    explicit_midi: regex::Regex,
    midi: regex::Regex,
    explicit_key: regex::Regex,
    key_before_bpm: regex::Regex,
    accidental_key: regex::Regex,
    tonal: regex::Regex,
    natural_end: regex::Regex,
}

fn filename_pitch(stem: &str) -> Option<(i32, Option<i32>)> {
    static PATTERNS: OnceLock<NotePatterns> = OnceLock::new();
    let patterns=PATTERNS.get_or_init(||{
        let compile=|source:&str|regex::Regex::new(source).expect("filename note pattern");
        NotePatterns {
            explicit_midi:compile(r"(?i)(?:^|[^\pL\d])(?:root(?:[ _-]+note)?|key|note)[ _:=\-]+([a-g])([#♯b♭]?)(-?[0-9])(?:$|[^\pL\d])"),
            midi:compile(r"(?i)(?:^|[^\pL\d])([a-g])([#♯b♭]?)(-?[0-9])(?:$|[^\pL\d])"),
            explicit_key:compile(r"(?i)(?:^|[^\pL\d])(?:root(?:[ _-]+note)?|key|note)[ _:=\-]+([a-g])([#♯b♭]?)(?:[ _-]*(?:minor|major|min|maj|m))?(?:$|[^\pL\d#♯♭])"),
            key_before_bpm:compile(r"(?i)(?:^|[^\pL\d])([a-g])([#♯b♭]?)(?:[ _-]*(?:minor|major|min|maj|m))?[ _-]+[0-9]{2,3}(?:\.[0-9]+)?\s*bpm(?:$|[^\pL\d])"),
            accidental_key:compile(r"(?:^|[^\pL\d])([A-G])([#♯b♭])(?:m|maj|min)?(?:$|[^\pL\d])"),
            tonal:compile(r"(?i)(?:^|[^\pL])(?:bass|keys|piano|synth|lead|pad|guitar|strings)(?:$|[^\pL])"),
            natural_end:compile(r"(?:^|[ _-])([A-G])()$"),
        }
    });
    let semitone = |c: &regex::Captures<'_>| {
        let note = match c[1].to_ascii_lowercase().as_str() {
            "c" => 0_i32,
            "d" => 2,
            "e" => 4,
            "f" => 5,
            "g" => 7,
            "a" => 9,
            _ => 11,
        };
        note + match c[2].to_ascii_lowercase().as_str() {
            "#" | "♯" => 1,
            "b" | "♭" => -1,
            _ => 0,
        }
    };
    for candidate in patterns
        .explicit_midi
        .captures(stem)
        .into_iter()
        .chain(patterns.midi.captures_iter(stem))
    {
        if let Ok(octave) = candidate[3].parse::<i32>() {
            let midi = (octave + 1) * 12 + semitone(&candidate);
            if (0..=127).contains(&midi) {
                return Some((midi.rem_euclid(12), Some(midi)));
            }
        }
    }
    patterns
        .explicit_key
        .captures(stem)
        .or_else(|| patterns.key_before_bpm.captures(stem))
        .or_else(|| patterns.accidental_key.captures(stem))
        .or_else(|| {
            if patterns.tonal.is_match(stem) {
                patterns.natural_end.captures(stem)
            } else {
                None
            }
        })
        .map(|candidate| (semitone(&candidate).rem_euclid(12), None))
}

pub fn vector_blob(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn load_vector(bytes: &[u8], dimensions: &[usize]) -> Option<Vec<f32>> {
    if dimensions.iter().sum::<usize>().checked_mul(4)? != bytes.len() {
        return None;
    }
    let values: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    values.iter().all(|v| v.is_finite()).then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_tempo_for_pulses_and_abstains_for_sustained_tone() {
        let samples: Vec<_> = (0..96000)
            .map(|i| {
                let phase = (i % 8000) as f32;
                (std::f32::consts::TAU * 200.0 * phase / 16000.0).sin() * (-phase / 80.0).exp()
            })
            .collect();
        let mut d = Descriptors::default();
        describe(&samples, -20.0, &mut d, &|| false).unwrap();
        assert!(d.bpm.is_some_and(|bpm| (bpm - 120.0).abs() < 4.0), "{d:?}");
        assert!(d.bpm_confidence.unwrap() > 0.25);
        let samples: Vec<_> = (0..96000)
            .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / 16000.0).sin())
            .collect();
        let mut d = Descriptors::default();
        describe(&samples, -4.0, &mut d, &|| false).unwrap();
        assert_eq!(d.bpm, None);
        assert!((d.frequency.unwrap() - 440.0).abs() < 1.0);
    }

    #[test]
    fn filename_note_requires_context_and_preserves_a_key_without_octave() {
        assert_eq!(filename_pitch("intro a moment"), None);
        assert_eq!(
            filename_pitch("snare A3 root note D♭4"),
            Some((1, Some(61)))
        );
        assert_eq!(
            filename_pitch("arpeggio key Eb minor 125bpm"),
            Some((3, None))
        );
        assert_eq!(filename_pitch("synth C"), Some((0, None)));
    }
}
