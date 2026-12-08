use std::{error::Error, io, num::NonZeroU32};

use clap::ValueEnum;
use vasilka_core::{FrameMap, SourceFrame, StereoFrame};
use vasilka_engine::{BLOCK_FRAMES, Feed, RenderStats};
use vasilka_media::{MediaInfo, PcmSource, PlaybackSource};

pub const RAM_COMPARE_FRAMES: usize = 32 * 1024 * 1024 / std::mem::size_of::<StereoFrame>();

pub fn output_frame_count(
    info: MediaInfo,
    start: u64,
    end: Option<u64>,
    rate: NonZeroU32,
) -> Option<u128> {
    let source_count = end.or(info.frames)?.checked_sub(start)?;
    Some((source_count as u128 * rate.get() as u128).div_ceil(info.sample_rate as u128))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    #[default]
    Stream,
    Ram,
}

pub struct Playback {
    input: Input,
    position: u64,
    origin: FrameMap,
    finished: bool,
}

enum Input {
    Stream(Box<PlaybackSource>),
    Ram(Vec<StereoFrame>),
}

impl Playback {
    pub fn new(
        source: PcmSource,
        start: u64,
        end: Option<u64>,
        rate: NonZeroU32,
        mode: Mode,
    ) -> Result<Self, Box<dyn Error>> {
        let info = source.info();
        let source_rate = NonZeroU32::new(info.sample_rate)
            .ok_or_else(|| io::Error::other("zero source rate"))?;
        let mut reader = PlaybackSource::new(source, start, end, rate)?;
        let input = match mode {
            Mode::Stream => Input::Stream(Box::new(reader)),
            Mode::Ram => {
                let expected_frames = output_frame_count(info, start, end, rate)
                    .unwrap_or(RAM_COMPARE_FRAMES as u128);
                if expected_frames > RAM_COMPARE_FRAMES as u128 {
                    return Err(
                        io::Error::other("range exceeds the 32 MiB RAM comparison limit").into(),
                    );
                }

                let mut prepared = Vec::new();
                prepared.try_reserve_exact(expected_frames as usize)?;
                let mut scratch = [[0.0; 2]; BLOCK_FRAMES];
                loop {
                    let count = reader.read(&mut scratch)?;
                    if count == 0 {
                        break;
                    }
                    if prepared.len() + count > RAM_COMPARE_FRAMES {
                        return Err(io::Error::other(
                            "range exceeds the 32 MiB RAM comparison limit",
                        )
                        .into());
                    }
                    if prepared.len() + count > prepared.capacity() {
                        let headroom = (RAM_COMPARE_FRAMES - prepared.len()).min(BLOCK_FRAMES * 16);
                        prepared.try_reserve_exact(headroom)?;
                    }
                    prepared.extend_from_slice(&scratch[..count]);
                }
                Input::Ram(prepared)
            }
        };

        Ok(Self {
            input,
            position: 0,
            origin: FrameMap::new(SourceFrame(start), source_rate, rate),
            finished: false,
        })
    }

    pub fn prepared_pcm_mut(&mut self) -> Option<&mut [StereoFrame]> {
        match &mut self.input {
            Input::Ram(frames) => Some(frames),
            Input::Stream(_) => None,
        }
    }

    pub fn fed_frames(&self) -> u64 {
        self.position
    }

    /// Fills the available slots. The audio thread owns only the consumer end.
    pub fn fill(&mut self, feed: &mut Feed) -> Result<(), Box<dyn Error>> {
        let mut scratch = [[0.0; 2]; BLOCK_FRAMES];
        for _ in 0..feed.free_blocks() {
            if self.finished {
                break;
            }
            let frames = match &mut self.input {
                Input::Stream(source) => {
                    let count = source.read(&mut scratch)?;
                    &scratch[..count]
                }
                Input::Ram(source) => {
                    let rest = &source[self.position as usize..];
                    &rest[..rest.len().min(BLOCK_FRAMES)]
                }
            };
            if frames.is_empty() {
                if self.position == 0 {
                    return Err(io::Error::other("source contains no playable frames").into());
                }
                self.finished = feed.try_finish();
                continue;
            }

            let map = self
                .origin
                .advance(self.position)
                .ok_or_else(|| io::Error::other("source position exceeds timeline limits"))?;
            if !feed.try_push_mapped(map, frames) {
                return Err(io::Error::other("failed to publish ready PCM block").into());
            }
            self.position += frames.len() as u64;
        }
        Ok(())
    }
}

pub fn print_stats(stats: RenderStats) {
    println!("output_frames = {}", stats.device_frames);
    println!("audio_frames = {}", stats.audio_frames);
    println!("underrun_frames = {}", stats.underrun_frames);
    println!("eof_silence_frames = {}", stats.eof_silence_frames);
    println!("dropped_spans = {}", stats.dropped_spans);
}
