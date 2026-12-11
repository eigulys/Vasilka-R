use std::{io, ops::Range};

use rustfft::{FftPlanner, num_complex::Complex};
use serde::{Deserialize, Serialize};

use crate::Clip;

#[derive(Clone, Debug)]
pub enum Effect {
    Gain(f32),
    Envelopes(Envelopes),
    Normalize(f32),
    FadeIn,
    FadeOut,
    Polarity,
    Silence,
    Swap,
    Dc,
    Gate(f32),
    TrimSilence(f32),
    Eq(Vec<Band>, u32),
    Noise {
        profile: Range<usize>,
        reduction: f32,
        sensitivity: f32,
    },
    Dynamics {
        threshold: f32,
        ratio: f32,
        release_ms: f32,
        squash: f32,
        limiter: bool,
        auto: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Filter {
    HighPass,
    Bell,
    LowPass,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub kind: Filter,
    pub enabled: bool,
    pub hz: f32,
    pub db: f32,
    pub q: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvelopePoint {
    pub position: f32,
    pub value: f32,
    pub bend: f32,
}

pub type Envelopes = [Vec<EnvelopePoint>; 3];

pub fn envelope_frame(
    frame: &mut [f32],
    curves: &Envelopes,
    position: f32,
    cursors: &mut [usize; 3],
) {
    let volume = envelope_value(&curves[0], position, &mut cursors[0], (0.0, 2.0), 1.0);
    scale(frame, volume);
    if let [left, right, ..] = frame {
        let pan = envelope_value(&curves[1], position, &mut cursors[1], (-1.0, 1.0), 0.0);
        *left *= 1.0 - pan.max(0.0);
        *right *= 1.0 + pan.min(0.0);
        let width = envelope_value(&curves[2], position, &mut cursors[2], (0.0, 2.0), 1.0);
        let mid = (*left + *right) * 0.5;
        let side = (*left - *right) * 0.5 * width;
        (*left, *right) = (mid + side, mid - side);
    }
}

pub fn envelope_segment(a: EnvelopePoint, b: EnvelopePoint, phase: f32, range: (f32, f32)) -> f32 {
    (a.value
        + (b.value - a.value) * phase
        + a.bend * 2.0 * (range.1 - range.0) * phase * (1.0 - phase))
        .clamp(range.0, range.1)
}

fn envelope_value(
    curve: &[EnvelopePoint],
    position: f32,
    index: &mut usize,
    range: (f32, f32),
    default: f32,
) -> f32 {
    if curve.is_empty() {
        return default;
    }
    if curve.len() == 1 {
        return curve[0].value;
    }
    while *index > 0 && position < curve[*index].position {
        *index -= 1;
    }
    while *index + 2 < curve.len() && position > curve[*index + 1].position {
        *index += 1;
    }
    let (a, b) = (curve[*index], curve[*index + 1]);
    let phase = ((position - a.position) / (b.position - a.position)).clamp(0.0, 1.0);
    envelope_segment(a, b, phase, range)
}

impl Clip {
    pub fn apply_with_mix(
        &mut self,
        range: Range<usize>,
        effect: &Effect,
        mix: &[EnvelopePoint],
    ) -> crate::editing::Result<()> {
        if mix.is_empty() {
            return self.apply(range, effect);
        }
        let channels = self.channels;
        let frames = self.frames();
        if range.is_empty()
            || range.end > frames
            || matches!(effect, Effect::TrimSilence(_) | Effect::Envelopes(_))
        {
            return Err(
                io::Error::other("Dry/wet requires a valid, unchanged sample range").into(),
            );
        }
        let samples = range.start * channels..range.end * channels;
        let dry = self.data[samples.clone()].to_vec();
        self.apply(range.clone(), effect)?;
        let mut cursor = 0;
        for (index, (wet, dry)) in self.data[samples]
            .chunks_exact_mut(channels)
            .zip(dry.chunks_exact(channels))
            .enumerate()
        {
            let position = (range.start + index) as f32 / (frames - 1).max(1) as f32;
            let amount = envelope_value(mix, position, &mut cursor, (0.0, 1.0), 1.0);
            for (wet, &dry) in wet.iter_mut().zip(dry) {
                *wet = dry + (*wet - dry) * amount;
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, range: Range<usize>, effect: &Effect) -> crate::editing::Result<()> {
        if range.is_empty() || range.end > self.frames() {
            return Err(io::Error::other("Choose a valid sample range").into());
        }
        if matches!(effect,Effect::Envelopes(curves) if !curves[1].is_empty()) && self.channels == 1
        {
            self.convert(2, self.rate)?;
        }
        let length = range.len();
        let channels = self.channels;
        let rate = self.rate;
        let total_frames = self.frames();
        let mut profile = None;
        if let Effect::Noise {
            profile: position, ..
        } = effect
        {
            if position.len() < 32 || position.end > self.frames() {
                return Err(io::Error::other("Noise profile needs at least 32 frames").into());
            }
            profile = Some(noise_reference(
                &self.data[position.start * channels..position.end * channels],
                channels,
            ));
        }
        let data = &mut self.data[range.start * channels..range.end * channels];
        match *effect {
            Effect::Gain(db) => scale(data, db_gain(db)),
            Effect::Envelopes(ref curves) => {
                let mut cursors = [0; 3];
                for (index, frame) in data.chunks_exact_mut(channels).enumerate() {
                    let position = (range.start + index) as f32 / (total_frames - 1).max(1) as f32;
                    envelope_frame(frame, curves, position, &mut cursors);
                }
            }
            Effect::Normalize(db) => self.normalize(range, db),
            Effect::FadeIn | Effect::FadeOut => {
                let fade_in = matches!(effect, Effect::FadeIn);
                for (n, frame) in data.chunks_exact_mut(channels).enumerate() {
                    let step = if fade_in { n } else { length - n - 1 };
                    scale(frame, step as f32 / (length - 1).max(1) as f32);
                }
            }
            Effect::Polarity => scale(data, -1.0),
            Effect::Silence => data.fill(0.0),
            Effect::Swap if channels >= 2 => {
                for frame in data.chunks_exact_mut(channels) {
                    frame.swap(0, 1);
                }
            }
            Effect::Swap => {}
            Effect::Dc => {
                for channel in 0..channels {
                    let mean = data
                        .iter()
                        .skip(channel)
                        .step_by(channels)
                        .map(|&x| f64::from(x))
                        .sum::<f64>()
                        / length as f64;
                    for sample in data.iter_mut().skip(channel).step_by(channels) {
                        *sample -= mean as f32;
                    }
                }
            }
            Effect::Gate(db) => {
                let threshold = db_gain(db);
                for frame in data.chunks_exact_mut(channels) {
                    if peak(frame) < threshold {
                        frame.fill(0.0);
                    }
                }
            }
            Effect::TrimSilence(db) => {
                if let Some(cut) = self.trim_silence_range(range, db) {
                    self.crop(cut);
                }
            }
            Effect::Eq(ref bands, oversampling) => {
                let original = length;
                let active: Vec<_> = bands.iter().copied().filter(|band| band.enabled).collect();
                if active.is_empty() {
                    return Ok(());
                }
                let effective_rate = rate.saturating_mul(oversampling.clamp(1, 8));
                if effective_rate > rate {
                    let mut block = Clip {
                        data: data.to_vec(),
                        channels,
                        rate,
                        markers: Default::default(),
                    };
                    block.convert_rate(effective_rate)?;
                    filter(&mut block.data, channels, effective_rate, rate, &active);
                    block.convert_rate(rate)?;
                    block.data.resize(original * channels, 0.0);
                    data.copy_from_slice(&block.data);
                } else {
                    filter(data, channels, rate, rate, &active);
                }
            }
            Effect::Noise {
                reduction,
                sensitivity,
                ..
            } => clean_noise(
                data,
                channels,
                &profile.unwrap(),
                db_gain(-reduction),
                sensitivity,
            ),
            Effect::Dynamics {
                threshold,
                ratio,
                release_ms,
                squash,
                limiter,
                auto,
            } => {
                let input_peak = peak(data);
                let lookahead = (rate / 200).max(1) as usize;
                let threshold = db_gain(threshold);
                let release = (-1.0 / (release_ms.max(1.0) * rate as f32 / 1000.0)).exp();
                let mut gain = 1.0_f32;
                let mut maxima = std::collections::VecDeque::new();
                let mut read = 0;
                for at in 0..length {
                    while read < (at + lookahead).min(length) {
                        let level = peak(&data[read * channels..(read + 1) * channels]);
                        while maxima.back().is_some_and(|&(_, value)| value <= level) {
                            maxima.pop_back();
                        }
                        maxima.push_back((read, level));
                        read += 1;
                    }
                    if maxima.front().is_some_and(|&(position, _)| position < at) {
                        maxima.pop_front();
                    }
                    let level = maxima.front().map_or(0.0, |&(_, value)| value);
                    let target = if level > threshold {
                        (threshold / level).powf(1.0 - 1.0 / ratio.max(1.0))
                    } else {
                        1.0
                    };
                    gain = if target < gain {
                        target
                    } else {
                        target + (gain - target) * release
                    };
                    scale(&mut data[at * channels..(at + 1) * channels], gain);
                }
                if auto {
                    let compressed_peak = peak(data);
                    if compressed_peak > 0.0 && compressed_peak < input_peak {
                        scale(data, input_peak / compressed_peak);
                    }
                }
                if limiter {
                    let ceiling = db_gain(-0.3);
                    let drive = db_gain(squash);
                    for frame in data.chunks_exact_mut(channels) {
                        let level = peak(frame);
                        scale(
                            frame,
                            if level > 0.0 {
                                drive.min(ceiling / level)
                            } else {
                                drive
                            },
                        );
                    }
                }
            }
        }
        self.validate()?;
        Ok(())
    }

    pub fn trim_silence_range(&self, range: Range<usize>, db: f32) -> Option<Range<usize>> {
        if range.is_empty() || range.end > self.frames() {
            return None;
        }
        let threshold = db_gain(db);
        let mut voiced = self.data[range.start * self.channels..range.end * self.channels]
            .chunks_exact(self.channels)
            .enumerate()
            .filter(|(_, frame)| peak(frame) >= threshold);
        let active = voiced.next().map(|(first, _)| {
            let last = voiced.next_back().map_or(first, |(position, _)| position);
            (first + range.start, last + range.start + 1)
        });
        let protected = self
            .markers
            .forward_loop
            .map(|(a, b)| (a as usize, b as usize));
        let (first, last) = match (active, protected) {
            (Some((a, b)), Some((first, last))) => (a.min(first), b.max(last)),
            (active, protected) => active.or(protected)?,
        };
        let window = (self.rate / 50) as usize;
        let start = (0..=first)
            .rev()
            .take(window + 1)
            .find(|&at| shared_crossing(self, at))
            .unwrap_or(first);
        let end = (last..=self.frames())
            .take(window + 1)
            .find(|&at| shared_crossing(self, at))
            .unwrap_or(last);
        (end - start >= 2).then_some(start..end)
    }

    pub fn loop_crossfade(&mut self, milliseconds: f32) -> io::Result<()> {
        if let Some(head) = self.blend_loop_tail(milliseconds)? {
            self.delete(head);
        }
        Ok(())
    }

    /// Blend the loop tail for audition and return the overlapped head range.
    /// Playback can skip that range when repeating without changing editor coordinates.
    pub fn blend_loop_tail(&mut self, milliseconds: f32) -> io::Result<Option<Range<usize>>> {
        let Some((start, end)) = self.markers.forward_loop else {
            return Ok(None);
        };
        let overlap = (milliseconds.max(0.0) * self.rate as f32 / 1000.0).round() as u64;
        if overlap == 0 {
            return Ok(None);
        }
        if overlap > (end - start) / 4 {
            return Err(io::Error::other(
                "Loop crossfade must fit in one quarter of the loop",
            ));
        }
        let (start, end, overlap) = (start as usize, end as usize, overlap as usize);
        for at in 0..overlap {
            let wet = (at + 1) as f32 / (overlap + 1) as f32;
            for channel in 0..self.channels {
                let tail = (end - overlap + at) * self.channels + channel;
                let head = (start + at) * self.channels + channel;
                self.data[tail] = self.data[tail] * (1.0 - wet) + self.data[head] * wet;
            }
        }
        Ok(Some(start..start + overlap))
    }
}

pub fn shared_crossing(clip: &Clip, at: usize) -> bool {
    if at == 0 || at >= clip.frames() {
        return true;
    }
    let channels = clip.channels;
    let first = (at - 1) * channels;
    (0..channels).all(|channel| {
        let (a, b) = (
            clip.data[first + channel],
            clip.data[first + channels + channel],
        );
        a == 0.0 || b == 0.0 || a.is_sign_positive() != b.is_sign_positive()
    })
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()))
}

fn db_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

fn scale(samples: &mut [f32], gain: f32) {
    for sample in samples {
        *sample *= gain;
    }
}

fn coefficients(band: Band, rate: u32, source_rate: u32) -> ([f64; 3], [f64; 3]) {
    let frequency = f64::from(band.hz).clamp(1.0, f64::from(source_rate) * 0.499);
    let omega = 2.0 * std::f64::consts::PI * frequency / f64::from(rate);
    let (sin, cos) = omega.sin_cos();
    let alpha = sin / (2.0 * f64::from(band.q).clamp(0.1, 20.0));
    // Both passes use half the requested bell gain in dB.
    let a = 10.0_f64.powf(f64::from(band.db) / 80.0);
    let g = (omega / 2.0).tan();
    let k = 1.0 / (1.0 + g);
    match band.kind {
        Filter::HighPass => ([k, -k, 0.0], [1.0, (g - 1.0) * k, 0.0]),
        Filter::LowPass => ([g * k, g * k, 0.0], [1.0, (g - 1.0) * k, 0.0]),
        Filter::Bell => (
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        ),
    }
}

pub fn response_db(bands: &[Band], rate: u32, oversampling: u32, hz: f32) -> f32 {
    let effective = rate.saturating_mul(oversampling.clamp(1, 8));
    let omega = 2.0 * std::f64::consts::PI * f64::from(hz) / f64::from(effective);
    let z = Complex::from_polar(1.0, -omega);
    let z2 = z * z;
    bands
        .iter()
        .copied()
        .filter(|band| band.enabled)
        .map(|band| {
            let (b, a) = coefficients(band, effective, rate);
            let magnitude = |c: [f64; 3]| (c[0] + c[1] * z + c[2] * z2).norm().max(1e-12);
            (40.0 * (magnitude(b) / magnitude(a)).log10()) as f32
        })
        .sum()
}

fn filter(samples: &mut [f32], channels: usize, rate: u32, source_rate: u32, bands: &[Band]) {
    for band in bands {
        let (b, a) = coefficients(*band, rate, source_rate);
        let (b, a) = (b.map(|x| x / a[0]), a.map(|x| x / a[0]));
        for channel in 0..channels {
            let source: Vec<_> = samples
                .iter()
                .skip(channel)
                .step_by(channels)
                .map(|&x| f64::from(x))
                .collect();
            let last = source.len().saturating_sub(1);
            let pad = last.min(9);
            let mut filtered = Vec::with_capacity(source.len() + pad * 2);
            filtered.extend((1..=pad).rev().map(|pos| 2.0 * source[0] - source[pos]));
            filtered.extend_from_slice(&source);
            filtered.extend((1..=pad).map(|pos| 2.0 * source[last] - source[last - pos]));
            for _ in 0..2 {
                let x = filtered[0];
                let dc = (b[0] + b[1] + b[2]) / (a[0] + a[1] + a[2]).max(1e-12);
                let (mut z1, mut z2) = ((dc - b[0]) * x, (b[2] - a[2] * dc) * x);
                for value in &mut filtered {
                    let y = b[0] * *value + z1;
                    z1 = b[1] * *value - a[1] * y + z2;
                    z2 = b[2] * *value - a[2] * y;
                    *value = y;
                }
                filtered.reverse();
            }
            for (target, value) in samples
                .iter_mut()
                .skip(channel)
                .step_by(channels)
                .zip(filtered.into_iter().skip(pad).take(source.len()))
            {
                *target = value as f32;
            }
        }
    }
}

const FFT: usize = 1024;
const HOP: usize = 256;

fn window() -> Vec<f32> {
    (0..FFT)
        .map(|index| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * index as f32 / FFT as f32).cos())
        .collect()
}

fn noise_reference(samples: &[f32], channels: usize) -> Vec<f32> {
    let frames = samples.len() / channels;
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    let window = window();
    let mut profile = vec![0.0; FFT / 2 + 1];
    let mut block = vec![Complex::default(); FFT];
    let mut count = 0;
    for start in (0..frames).step_by(HOP) {
        for channel in 0..channels {
            for (n, value) in block.iter_mut().enumerate() {
                *value = Complex::new(
                    samples
                        .get((start + n) * channels + channel)
                        .copied()
                        .unwrap_or(0.0)
                        * window[n],
                    0.0,
                );
            }
            fft.process(&mut block);
            for (target, value) in profile.iter_mut().zip(&block) {
                *target += value.norm_sqr();
            }
            count += 1;
        }
    }
    for power in &mut profile {
        *power /= count.max(1) as f32;
    }
    profile
}

fn clean_noise(
    samples: &mut [f32],
    channels: usize,
    profile: &[f32],
    floor: f32,
    sensitivity: f32,
) {
    let frames = samples.len() / channels;
    let mut planner = FftPlanner::new();
    let (forward, inverse) = (planner.plan_fft_forward(FFT), planner.plan_fft_inverse(FFT));
    let window = window();
    let mut mixed = vec![0.0; samples.len()];
    let mut weight = vec![0.0; frames];
    let mut blocks = vec![vec![Complex::default(); FFT]; channels];
    let mut gain = vec![1.0; FFT / 2 + 1];
    let mut desired = gain.clone();
    for offset in (0..frames + FFT - HOP).step_by(HOP) {
        let start = offset as isize - (FFT - HOP) as isize;
        for (channel, block) in blocks.iter_mut().enumerate() {
            for (n, value) in block.iter_mut().enumerate() {
                let frame = start + n as isize;
                let sample = if (0..frames as isize).contains(&frame) {
                    samples[frame as usize * channels + channel]
                } else {
                    0.0
                };
                *value = Complex::new(sample * window[n], 0.0);
            }
            forward.process(block);
        }
        for (bin, target) in desired.iter_mut().enumerate() {
            let signal = blocks
                .iter()
                .map(|block| block[bin].norm_sqr())
                .sum::<f32>()
                / channels as f32;
            *target = (1.0 - sensitivity * profile[bin] / signal.max(1e-20))
                .clamp(floor * floor, 1.0)
                .sqrt();
        }
        for (bin, level) in gain.iter_mut().enumerate() {
            let first = bin.saturating_sub(1);
            let last = (bin + 1).min(desired.len() - 1);
            let smooth = desired[first..=last].iter().sum::<f32>() / (last - first + 1) as f32;
            *level = 0.6 * *level + 0.4 * smooth;
        }
        for (channel, block) in blocks.iter_mut().enumerate() {
            for (bin, value) in block.iter_mut().enumerate() {
                *value *= gain[bin.min(FFT - bin)];
            }
            inverse.process(block);
            for (n, value) in block.iter().enumerate() {
                let frame = start + n as isize;
                if (0..frames as isize).contains(&frame) {
                    let at = frame as usize;
                    mixed[at * channels + channel] += value.re * window[n] / FFT as f32;
                    if channel == 0 {
                        weight[at] += window[n] * window[n];
                    }
                }
            }
        }
    }
    for (frame, (target, source)) in samples
        .chunks_exact_mut(channels)
        .zip(mixed.chunks_exact(channels))
        .enumerate()
    {
        for (sample, value) in target.iter_mut().zip(source) {
            *sample = *value / weight[frame].max(1e-8);
        }
    }
}

pub fn spectrum(clip: &Clip, width: usize, height: usize) -> Vec<f32> {
    let mut image = vec![0.0; width * height];
    if width == 0 || height == 0 {
        return image;
    }
    let fft = FftPlanner::new().plan_fft_forward(FFT);
    let window = window();
    let mut block = vec![Complex::default(); FFT];
    let channels = clip.channels;
    let frames = clip.frames();
    let frequency_bins: Vec<_> = (0..height)
        .map(|row| {
            let curve = 1.0 - row as f32 / height as f32;
            (1.0_f32 + (FFT / 2 - 1) as f32)
                .powf(curve)
                .round()
                .clamp(1.0, (FFT / 2) as f32) as usize
        })
        .collect();
    for column in 0..width {
        let center = (column * frames / width) as isize;
        for (index, value) in block.iter_mut().enumerate() {
            let frame = center + index as isize - FFT as isize / 2;
            let sample = if (0..frames as isize).contains(&frame) {
                let start = frame as usize * channels;
                clip.data[start..start + channels]
                    .iter()
                    .copied()
                    .max_by(|a, b| a.abs().total_cmp(&b.abs()))
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            *value = Complex::new(window[index] * sample, 0.0);
        }
        fft.process(&mut block);
        for (row, &bin) in frequency_bins.iter().enumerate() {
            let db = 20.0 * (block[bin].norm() / (FFT as f32 * 0.25)).max(1e-6).log10();
            image[row * width + column] = ((db + 84.0) / 84.0).clamp(0.0, 1.0);
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_silence_preserves_every_loop_frame_and_translates_cues() {
        let mut clip = Clip {
            data: [vec![0.0; 20], vec![0.4; 4], vec![0.0; 56]].concat(),
            channels: 1,
            rate: 8000,
            markers: crate::WaveMarkers {
                forward_loop: Some((26, 42)),
                cues: vec![crate::Cue {
                    id: 1,
                    frame: 34,
                    label: None,
                }],
                ..Default::default()
            },
        };
        let expected = clip.data[26..42].to_vec();
        clip.apply(0..clip.frames(), &Effect::TrimSilence(-20.0))
            .unwrap();
        let (start, end) = clip.markers.forward_loop.unwrap();
        assert!(clip.frames() < 30);
        assert_eq!(&clip.data[start as usize..end as usize], expected);
        assert_eq!(clip.markers.cues[0].frame, start + 8);
    }

    #[test]
    fn bell_response_and_processed_signal_match_requested_boost_and_cut() {
        let original = Clip {
            data: (0..4096)
                .map(|i| (std::f32::consts::TAU * i as f32 / 8.0).sin() * 0.02)
                .collect(),
            rate: 8000,
            channels: 1,
            markers: Default::default(),
        };
        for db in [-24.0, 24.0] {
            let band = Band {
                enabled: true,
                kind: Filter::Bell,
                hz: 1000.0,
                db,
                q: 0.707,
            };
            assert!((response_db(&[band], 8000, 4, 1000.0) - db).abs() < 0.001);
            let mut wet = original.clone();
            wet.apply(0..wet.frames(), &Effect::Eq(vec![band], 1))
                .unwrap();
            let measured =
                20.0 * (peak(&wet.data[1024..3072]) / peak(&original.data[1024..3072])).log10();
            assert!((measured - db).abs() < 0.01, "{measured}");
        }
    }

    #[test]
    fn auto_gain_only_compensates_compression_and_limiter_keeps_its_ceiling() {
        let dry = Clip {
            data: vec![0.5; 128],
            channels: 1,
            rate: 8000,
            markers: Default::default(),
        };
        let render = |threshold, auto, limiter, squash| {
            let mut clip = dry.clone();
            clip.apply(
                0..clip.frames(),
                &Effect::Dynamics {
                    threshold,
                    ratio: 4.0,
                    release_ms: 65.0,
                    squash,
                    limiter,
                    auto,
                },
            )
            .unwrap();
            peak(&clip.data)
        };
        assert_eq!(render(0.0, true, true, 0.0), 0.5);
        let expected = 0.5 * (db_gain(-20.0) / 0.5).powf(0.75);
        assert!((render(-20.0, false, false, 0.0) - expected).abs() < 1e-6);
        assert!((render(-20.0, true, false, 0.0) - 0.5).abs() < 1e-6);
        assert!((render(-20.0, true, true, 12.0) - db_gain(-0.3)).abs() < 1e-6);
    }

    #[test]
    fn forward_backward_pass_filter_is_six_db_down_at_cutoff() {
        for kind in [Filter::HighPass, Filter::LowPass] {
            for factor in [1, 2, 4, 8] {
                let band = Band {
                    kind,
                    enabled: true,
                    hz: 1200.0,
                    db: 0.0,
                    q: 0.707,
                };
                assert!((response_db(&[band], 48000, factor, 1200.0) + 6.0206).abs() < 0.001);
            }
        }
    }
}
