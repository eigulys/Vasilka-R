//! Working PCM and the RIFF writer shared by the editor and project renderer.
use std::{
    io::{self, Write},
    ops::Range,
    path::Path,
};

use crate::{PcmSource, WaveMarkers, wave_markers};
use serde::{Deserialize, Serialize};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_SAMPLES: usize = 64 * 1024 * 1024;

#[derive(Debug)]
struct EditingLimit;

impl std::fmt::Display for EditingLimit {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Audio exceeds the 256 MiB editing limit. Select a smaller region.")
    }
}

impl std::error::Error for EditingLimit {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    Pcm16,
    #[default]
    Pcm24,
    Float32,
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub data: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
    pub markers: WaveMarkers,
}

impl Clip {
    pub fn load(path: &Path) -> Result<Self> {
        Self::decode(path, None)
    }

    pub fn load_range(path: &Path, range: Range<u64>) -> Result<Self> {
        if range.end.saturating_sub(range.start) < 2 {
            return Err(io::Error::other("Choose a region of at least two frames").into());
        }
        Self::decode(path, Some(range))
    }

    /// Keep source coordinates unless the PCM limit requires loading just the selection.
    pub fn load_for_edit(
        path: &Path,
        selection: Option<Range<u64>>,
    ) -> Result<(Self, Option<Range<u64>>)> {
        match (Self::load(path), selection) {
            (Err(error), Some(range)) if error.is::<EditingLimit>() => {
                let clip = Self::load_range(path, range.clone())?;
                Ok((clip, Some(range)))
            }
            (result, _) => result.map(|clip| (clip, None)),
        }
    }

    fn decode(path: &Path, range: Option<Range<u64>>) -> Result<Self> {
        let mut source = PcmSource::open(path)?;
        let info = source.info();
        let channels = info.channels.count();
        let mut remaining = range.as_ref().map(|range| range.end - range.start);
        let limit = (MAX_SAMPLES / channels) as u64;
        if remaining
            .or(info.frames)
            .is_some_and(|frames| frames > limit)
        {
            return Err(EditingLimit.into());
        }
        if let Some(range) = &range {
            if info.frames.is_some_and(|frames| range.end > frames) {
                return Err(io::Error::other("The selected region extends past the source").into());
            }
            source.seek_stereo(range.start)?;
        }
        let mut data = Vec::new();
        let mut block = vec![0.0; 8192 * channels];
        while remaining != Some(0) {
            let count = remaining.map_or(8192, |frames| frames.min(8192)) as usize;
            let read = source.read_interleaved(&mut block[..count * channels])?;
            if read == 0 {
                break;
            }
            if read * channels > MAX_SAMPLES - data.len() {
                return Err(EditingLimit.into());
            }
            data.extend_from_slice(&block[..read * channels]);
            if let Some(remaining) = &mut remaining {
                *remaining -= read as u64;
            }
        }
        if remaining.is_some_and(|frames| frames != 0) {
            return Err(io::Error::other("The selected region extends past decoded audio").into());
        }
        if data.len() == channels {
            data.resize(channels * 2, 0.0);
        }
        let mut markers = wave_markers(path)?;
        if let Some(range) = range {
            crop_markers(&mut markers, range.start, range.end);
        }
        let mut clip = Self {
            data,
            rate: info.sample_rate,
            channels,
            markers,
        };
        clip.fix_markers();
        clip.validate()?;
        Ok(clip)
    }

    pub fn frames(&self) -> usize {
        self.data.len() / self.channels
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.channels == 0
            || self.rate == 0
            || self.data.len() < 2 * self.channels
            || !self.data.len().is_multiple_of(self.channels)
            || self.data.len() > MAX_SAMPLES
            || self.data.iter().any(|sample| !sample.is_finite())
        {
            return Err(io::Error::other(
                "Audio has invalid PCM or exceeds the editing limit",
            ));
        }
        Ok(())
    }

    pub fn fix_markers(&mut self) {
        let frames = self.frames() as u64;
        self.markers.cues.retain(|cue| cue.frame < frames);
        self.markers.forward_loop = self
            .markers
            .forward_loop
            .filter(|&(start, end)| start < end && end <= frames);
    }

    pub fn crop(&mut self, range: Range<usize>) {
        self.data.truncate(range.end * self.channels);
        self.data.drain(..range.start * self.channels);
        crop_markers(&mut self.markers, range.start as u64, range.end as u64);
        self.fix_markers();
    }

    pub fn delete(&mut self, range: Range<usize>) {
        self.data
            .drain(range.start * self.channels..range.end * self.channels);
        let (start, end) = (range.start as u64, range.end as u64);
        self.markers.cues.retain_mut(|cue| {
            if cue.frame >= end {
                cue.frame -= end - start;
                true
            } else {
                cue.frame < start
            }
        });
        let map = |at: u64| at - at.saturating_sub(start).min(end - start);
        self.markers.forward_loop = self.markers.forward_loop.map(|(a, b)| (map(a), map(b)));
        self.fix_markers();
    }

    pub fn insert(&mut self, at: usize, mut other: Self) -> Result<()> {
        other.convert(other.channels.max(1).min(self.channels), self.rate)?;
        let inserted = other.frames();
        if inserted > (MAX_SAMPLES - self.data.len()) / self.channels {
            return Err(io::Error::other("Pasted audio exceeds the editing limit").into());
        }
        let channels = other.channels;
        let data = other.data.chunks_exact(channels).flat_map(|frame| {
            (0..self.channels).map(move |channel| frame[channel.min(channels - 1)])
        });
        self.data
            .splice(at * self.channels..at * self.channels, data);
        let (at, added) = (at as u64, inserted as u64);
        for cue in &mut self.markers.cues {
            if cue.frame >= at {
                cue.frame += added;
            }
        }
        if let Some((a, b)) = &mut self.markers.forward_loop {
            if *a >= at {
                *a += added;
            }
            if *b > at {
                *b += added;
            }
        }
        let mut id = self
            .markers
            .cues
            .iter()
            .map(|cue| cue.id)
            .max()
            .unwrap_or(0);
        for mut cue in other.markers.cues {
            let Some(next) = id.checked_add(1) else { break };
            id = next;
            cue.id = id;
            cue.frame += at;
            self.markers.cues.push(cue);
        }
        Ok(())
    }

    pub fn reverse(&mut self, range: Range<usize>) {
        let channels = self.channels;
        let (start, end) = (range.start, range.end);
        for a in 0..(end - start) / 2 {
            for channel in 0..channels {
                self.data.swap(
                    (start + a) * channels + channel,
                    (end - 1 - a) * channels + channel,
                );
            }
        }
        let (start, end) = (start as u64, end as u64);
        for cue in &mut self.markers.cues {
            if (start..end).contains(&cue.frame) {
                cue.frame = start + (end - 1 - cue.frame);
            }
        }
        self.markers.forward_loop = self.markers.forward_loop.and_then(|(a, b)| {
            if a >= start && b <= end {
                Some((start + (end - b), start + (end - a)))
            } else if b <= start || a >= end {
                Some((a, b))
            } else {
                None
            }
        });
    }

    pub fn normalize(&mut self, range: Range<usize>, target_db: f32) {
        let samples = &mut self.data[range.start * self.channels..range.end * self.channels];
        let peak = samples
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        if peak > 0.0 {
            let gain = 10.0_f32.powf(target_db / 20.0) / peak;
            for sample in samples {
                *sample *= gain;
            }
        }
    }

    pub fn convert(&mut self, channels: usize, rate: u32) -> Result<()> {
        self.validate()?;
        if channels == 0 || !(8000..=192000).contains(&rate) && rate != self.rate {
            return Err(io::Error::other("Invalid output channel count or sample rate").into());
        }
        if self.frames() > MAX_SAMPLES / channels {
            return Err(io::Error::other("Converted audio exceeds the editing limit").into());
        }
        if self.channels != channels {
            self.data = self
                .data
                .chunks_exact(self.channels)
                .flat_map(|frame| {
                    let average = frame.iter().sum::<f32>() / frame.len() as f32;
                    std::iter::repeat_n(average, channels)
                })
                .collect();
            self.channels = channels;
        }
        self.convert_rate(rate)
    }

    pub(crate) fn convert_rate(&mut self, rate: u32) -> Result<()> {
        let channels = self.channels;
        if self.rate != rate {
            let frames = self.frames();
            let scale = f64::from(rate) / f64::from(self.rate);
            let output_frames = (frames as f64 * scale).round().max(2.0) as usize;
            if output_frames > MAX_SAMPLES / channels {
                return Err(io::Error::other("Resampled audio exceeds the editing limit").into());
            }
            let mut output = Vec::with_capacity(output_frames * channels);
            for frame in 0..output_frames {
                let position = (frame as f64 / scale).min((frames - 1) as f64);
                let center = position.floor() as isize;
                let start = (center - 15).max(0);
                let end = (center + 16).min(frames as isize - 1);
                let cutoff = scale.min(1.0);
                let mut weights = [0.0; 32];
                let mut sum = 0.0;
                for at in start..=end {
                    let distance = at as f64 - position;
                    let angle = std::f64::consts::PI * distance * cutoff;
                    let sinc = if angle.abs() < 1e-12 {
                        1.0
                    } else {
                        angle.sin() / angle
                    };
                    let window = 0.5 + 0.5 * (std::f64::consts::PI * distance / 16.0).cos();
                    weights[(at - start) as usize] = sinc * window;
                    sum += sinc * window;
                }
                for channel in 0..channels {
                    let sample = (start..=end)
                        .map(|at| {
                            f64::from(self.data[at as usize * channels + channel])
                                * weights[(at - start) as usize]
                        })
                        .sum::<f64>();
                    output.push((sample / sum) as f32);
                }
            }
            let map = |frame: u64| (frame as f64 * scale).round() as u64;
            self.markers.forward_loop = self
                .markers
                .forward_loop
                .map(|(a, b)| (map(a), map(b).min(output_frames as u64)));
            for cue in &mut self.markers.cues {
                cue.frame = map(cue.frame).min(output_frames as u64 - 1);
            }
            self.data = output;
            self.rate = rate;
            self.fix_markers();
        }
        Ok(())
    }

    pub fn write_wav(&self, out: &mut impl Write, encoding: Encoding) -> io::Result<()> {
        self.validate()?;
        if self.data.iter().any(|x| x.abs() > 1.0 + 1e-6) {
            return Err(io::Error::other(
                "Rendered audio clips. Reduce gain or normalize before saving",
            ));
        }
        let (kind, bits) = match encoding {
            Encoding::Pcm16 => (1_u16, 16_u16),
            Encoding::Pcm24 => (1, 24),
            Encoding::Float32 => (3, 32),
        };
        let channels = u16::try_from(self.channels).map_err(io::Error::other)?;
        let align = channels
            .checked_mul(bits / 8)
            .ok_or_else(|| io::Error::other("Invalid WAV layout"))?;
        let mut header = Vec::new();
        header.extend(kind.to_le_bytes());
        header.extend(channels.to_le_bytes());
        header.extend(self.rate.to_le_bytes());
        header.extend(
            self.rate
                .checked_mul(u32::from(align))
                .ok_or_else(|| io::Error::other("Invalid WAV byte rate"))?
                .to_le_bytes(),
        );
        header.extend(align.to_le_bytes());
        header.extend(bits.to_le_bytes());
        let mut chunks = Vec::new();
        chunk(&mut chunks, b"fmt ", &header);
        if encoding == Encoding::Float32 {
            chunk(&mut chunks, b"fact", &(self.frames() as u32).to_le_bytes());
        }
        let markers = &self.markers;
        if markers.forward_loop.is_some() || markers.unity_midi.is_some() {
            let mut smpl = vec![0; 36];
            smpl[8..12].copy_from_slice(&(1_000_000_000 / self.rate).to_le_bytes());
            smpl[12..16].copy_from_slice(&markers.unity_midi.unwrap_or(60).min(127).to_le_bytes());
            if let Some((a, b)) = markers
                .forward_loop
                .filter(|&(a, b)| a < b && b <= self.frames() as u64)
            {
                smpl[28] = 1;
                for value in [0, 0, a as u32, b as u32 - 1, 0, 0] {
                    smpl.extend(value.to_le_bytes());
                }
            }
            chunk(&mut chunks, b"smpl", &smpl);
        }
        let mut cues = vec![0; 4];
        let mut labels = b"adtl".to_vec();
        let mut count = 0_u32;
        for cue in markers
            .cues
            .iter()
            .filter(|cue| cue.frame < self.frames() as u64)
        {
            count += 1;
            cues.extend(cue.id.to_le_bytes());
            cues.extend((cue.frame as u32).to_le_bytes());
            cues.extend(b"data");
            cues.extend([0; 8]);
            cues.extend((cue.frame as u32).to_le_bytes());
            if let Some(label) = &cue.label {
                let mut bytes = cue.id.to_le_bytes().to_vec();
                bytes.extend(label.as_bytes().iter().copied().filter(|&b| b != 0));
                bytes.push(0);
                chunk(&mut labels, b"labl", &bytes);
            }
        }
        if count > 0 {
            cues[..4].copy_from_slice(&count.to_le_bytes());
            chunk(&mut chunks, b"cue ", &cues);
        }
        if labels.len() > 4 {
            chunk(&mut chunks, b"LIST", &labels);
        }
        let bytes =
            u32::try_from(self.data.len() * usize::from(bits / 8)).map_err(io::Error::other)?;
        let size = u32::try_from(12 + chunks.len() + bytes as usize + (bytes % 2) as usize)
            .map_err(io::Error::other)?;
        out.write_all(b"RIFF")?;
        out.write_all(&size.to_le_bytes())?;
        out.write_all(b"WAVE")?;
        out.write_all(&chunks)?;
        out.write_all(b"data")?;
        out.write_all(&bytes.to_le_bytes())?;
        let mut buffer = Vec::with_capacity(16384);
        for block in self.data.chunks(4096) {
            for &sample in block {
                match encoding {
                    Encoding::Pcm16 => {
                        buffer.extend(((sample * 32768.0).round() as i16).to_le_bytes())
                    }
                    Encoding::Pcm24 => buffer.extend(
                        &((sample * 8388608.0).round().clamp(-8388608.0, 8388607.0) as i32)
                            .to_le_bytes()[..3],
                    ),
                    Encoding::Float32 => buffer.extend(sample.to_le_bytes()),
                }
            }
            out.write_all(&buffer)?;
            buffer.clear();
        }
        if bytes % 2 != 0 {
            out.write_all(&[0])?;
        }
        Ok(())
    }
}

fn crop_markers(markers: &mut WaveMarkers, start: u64, end: u64) {
    markers.cues.retain_mut(|cue| {
        if !(start..end).contains(&cue.frame) {
            return false;
        }
        cue.frame -= start;
        true
    });
    markers.forward_loop = markers
        .forward_loop
        .and_then(|(a, b)| (a >= start && b <= end).then(|| (a - start, b - start)));
}

fn chunk(chunks: &mut Vec<u8>, id: &[u8; 4], bytes: &[u8]) {
    chunks.extend(id);
    chunks.extend((bytes.len() as u32).to_le_bytes());
    chunks.extend(bytes);
    if !bytes.len().is_multiple_of(2) {
        chunks.push(0);
    }
}
