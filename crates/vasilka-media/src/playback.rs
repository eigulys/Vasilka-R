use std::{error::Error, io, num::NonZeroU32};

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, Fft, FixedAsync, FixedSync, Resampler, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};
use vasilka_core::StereoFrame;

use crate::PcmSource;

const FFT_CHUNK: usize = 512;
const MAX_RATE_BLOCK: usize = 4096;

pub struct PlaybackSource {
    source: PcmSource,
    remaining_source: Option<u64>,
    converter: Option<Box<StereoResampler>>,
}

impl PlaybackSource {
    pub fn new(
        mut source: PcmSource,
        start: u64,
        end: Option<u64>,
        output_rate: NonZeroU32,
    ) -> Result<Self, Box<dyn Error>> {
        let info = source.info();
        if end.is_some_and(|frame| frame <= start)
            || info
                .frames
                .is_some_and(|length| start >= length || end.is_some_and(|frame| frame > length))
        {
            return Err(io::Error::other("requested range is outside the source").into());
        }

        source.seek_stereo(start)?;
        let output_rate = output_rate.get();
        let converter = (info.sample_rate != output_rate)
            .then(|| StereoResampler::new(info.sample_rate, output_rate).map(Box::new))
            .transpose()?;
        Ok(Self {
            source,
            remaining_source: end.map(|end| end - start),
            converter,
        })
    }

    pub fn restart(&mut self, start: u64, end: u64) -> Result<(), Box<dyn Error>> {
        if start >= end || self.source.info().frames.is_some_and(|frames| end > frames) {
            return Err(io::Error::other("invalid repeat region").into());
        }
        self.source.seek_stereo(start)?;
        self.remaining_source = Some(end - start);
        if let Some(converter) = self.converter.as_mut() {
            converter.reset();
        }
        Ok(())
    }

    pub fn read(&mut self, output: &mut [StereoFrame]) -> Result<usize, Box<dyn Error>> {
        match self.converter.as_mut() {
            Some(converter) => converter.read(&mut self.source, &mut self.remaining_source, output),
            None => read_range(&mut self.source, &mut self.remaining_source, output),
        }
    }
}

fn read_range(
    source: &mut PcmSource,
    remaining: &mut Option<u64>,
    output: &mut [StereoFrame],
) -> Result<usize, Box<dyn Error>> {
    let count = remaining.map_or(output.len(), |frames| {
        frames.min(output.len() as u64) as usize
    });
    let read = source.read_stereo(&mut output[..count])?;
    if let Some(frames) = remaining {
        if read < count {
            return Err(io::Error::other("source ended inside the requested range").into());
        }
        *frames -= read as u64;
    }
    Ok(read)
}

struct StereoResampler {
    resampler: Box<dyn Resampler<f32>>,
    input: Vec<StereoFrame>,
    output: Vec<StereoFrame>,
    cursor: usize,
    valid_end: usize,
    delay: usize,
    frames_in: u64,
    frames_out: u64,
    reached_end: bool,
    input_rate: u32,
    output_rate: u32,
}

impl StereoResampler {
    fn new(input_rate: u32, output_rate: u32) -> Result<Self, Box<dyn Error>> {
        let (mut a, mut b) = (input_rate, output_rate);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let input_unit = (input_rate / a) as usize;
        let output_unit = (output_rate / a) as usize;
        let max_multiple = MAX_RATE_BLOCK / input_unit.max(output_unit);
        // Chromatic playback often produces relatively prime rates. Keep the
        // working set bounded without rounding those ratios to an FFT grid.
        let resampler: Box<dyn Resampler<f32>> = if max_multiple == 0 {
            let ratio = f64::from(output_rate) / f64::from(input_rate);
            if !(1.0 / 128.0..=128.0).contains(&ratio) {
                return Err(io::Error::other("unsupported playback rate ratio").into());
            }
            Box::new(Async::new_sinc(
                ratio,
                1.0,
                &SincInterpolationParameters {
                    sinc_len: 128,
                    f_cutoff: None,
                    interpolation: SincInterpolationType::Cubic,
                    oversampling_factor: 16,
                    window: WindowFunction::BlackmanHarris2,
                },
                FFT_CHUNK,
                2,
                FixedAsync::Input,
            )?)
        } else {
            let chunk = input_unit * FFT_CHUNK.div_ceil(input_unit).min(max_multiple);
            Box::new(Fft::new(
                input_rate as usize,
                output_rate as usize,
                chunk,
                2,
                FixedSync::Both,
            )?)
        };
        let input = vec![[0.0; 2]; resampler.input_frames_next()];
        let output = vec![[0.0; 2]; resampler.output_frames_max()];
        Ok(Self {
            delay: resampler.output_delay(),
            resampler,
            input,
            output,
            cursor: 0,
            valid_end: 0,
            frames_in: 0,
            frames_out: 0,
            reached_end: false,
            input_rate,
            output_rate,
        })
    }

    fn read(
        &mut self,
        source: &mut PcmSource,
        remaining: &mut Option<u64>,
        target: &mut [StereoFrame],
    ) -> Result<usize, Box<dyn Error>> {
        let mut written = 0;
        while written < target.len() {
            if self.cursor == self.valid_end && !self.convert(source, remaining)? {
                break;
            }
            let count = (target.len() - written).min(self.valid_end - self.cursor);
            target[written..written + count]
                .copy_from_slice(&self.output[self.cursor..self.cursor + count]);
            written += count;
            self.cursor += count;
            self.frames_out += count as u64;
        }
        Ok(written)
    }

    fn reset(&mut self) {
        self.resampler.reset();
        self.cursor = 0;
        self.valid_end = 0;
        self.delay = self.resampler.output_delay();
        self.frames_in = 0;
        self.frames_out = 0;
        self.reached_end = false;
    }

    fn convert(
        &mut self,
        source: &mut PcmSource,
        remaining: &mut Option<u64>,
    ) -> Result<bool, Box<dyn Error>> {
        if !self.reached_end {
            let count = read_range(source, remaining, &mut self.input)?;
            self.frames_in += count as u64;
            self.reached_end = count < self.input.len();
            self.input[count..].fill([0.0; 2]);
        } else {
            // Flush the filter delay after the final source chunk.
            self.input.fill([0.0; 2]);
        }
        let total_output =
            (self.frames_in as u128 * self.output_rate as u128).div_ceil(self.input_rate as u128);
        let pending = total_output.saturating_sub(self.frames_out as u128);
        if self.reached_end && pending == 0 {
            return Ok(false);
        }

        let input = InterleavedSlice::new(self.input.as_flattened(), 2, self.input.len())?;
        let output_len = self.output.len();
        let mut output = InterleavedSlice::new_mut(self.output.as_flattened_mut(), 2, output_len)?;
        let (_, generated) = self
            .resampler
            .process_into_buffer(&input, &mut output, None)?;

        self.cursor = self.delay.min(generated);
        self.delay -= self.cursor;
        self.valid_end = self.cursor + ((generated - self.cursor) as u128).min(pending) as usize;
        if self.output[self.cursor..self.valid_end]
            .as_flattened()
            .iter()
            .any(|sample| !sample.is_finite())
        {
            return Err(io::Error::other("resampler produced nonfinite PCM").into());
        }
        Ok(true)
    }
}
