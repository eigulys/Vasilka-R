#![forbid(unsafe_code)]

//! The callback-side renderer consumes ready PCM and reports scheduled spans.

pub mod capture;
pub mod capture_device;
pub mod transport;
pub mod worker;

use rtrb::{Consumer, Producer, RingBuffer};
use vasilka_core::{FrameMap, SourceFrame, StereoFrame};

pub const BLOCK_FRAMES: usize = 256;

#[derive(Clone, Copy)]
struct Block {
    start: FrameMap,
    frames: [StereoFrame; BLOCK_FRAMES],
    len: usize,
    repeat: Option<RepeatBlock>,
}

#[derive(Clone, Copy)]
struct RepeatBlock {
    lead: usize,
    period: usize,
    start: FrameMap,
}

impl Block {
    const EMPTY: Self = Self {
        start: FrameMap::same_rate(SourceFrame(0)),
        frames: [[0.0; 2]; BLOCK_FRAMES],
        len: 0,
        repeat: None,
    };

    fn span(&self, offset: usize) -> (FrameMap, usize) {
        let (map, phase, limit) = match self.repeat {
            Some(repeat) if offset >= repeat.lead => {
                let phase = (offset - repeat.lead) % repeat.period;
                (repeat.start, phase, repeat.period - phase)
            }
            Some(repeat) => (self.start, offset, repeat.lead - offset),
            None => (self.start, offset, self.len - offset),
        };
        (
            map.advance(phase as u64).expect("validated PCM block"),
            limit,
        )
    }
}

pub struct Feed {
    pcm: Producer<Block>,
    finished: bool,
}

impl Feed {
    pub fn free_blocks(&self) -> usize {
        self.pcm.slots()
    }

    /// Returns false if the block cannot be queued. The caller retains the frames.
    pub fn try_push(&mut self, start: SourceFrame, frames: &[StereoFrame]) -> bool {
        self.try_push_mapped(FrameMap::same_rate(start), frames)
    }

    pub fn try_push_mapped(&mut self, start: FrameMap, frames: &[StereoFrame]) -> bool {
        self.try_push_block(start, frames, None)
    }

    fn try_push_block(
        &mut self,
        start: FrameMap,
        frames: &[StereoFrame],
        repeat: Option<RepeatBlock>,
    ) -> bool {
        if self.finished
            || frames.is_empty()
            || frames.len() > BLOCK_FRAMES
            || start.advance((frames.len() - 1) as u64).is_none()
            || repeat.is_some_and(|r| {
                r.lead == 0 || r.period == 0 || r.start.advance((r.period - 1) as u64).is_none()
            })
        {
            return false;
        }
        let mut block = Block {
            start,
            len: frames.len(),
            repeat,
            ..Block::EMPTY
        };
        block.frames[..frames.len()].copy_from_slice(frames);
        self.pcm.push(block).is_ok()
    }

    /// Queues EOF after all accepted PCM. A full queue permits a retry.
    pub fn try_finish(&mut self) -> bool {
        if !self.finished {
            self.finished = self.pcm.push(Block::EMPTY).is_ok();
        }
        self.finished
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledSpan {
    pub epoch: u64,
    pub generation: u64,
    pub device_frame: u64,
    pub source: FrameMap,
    pub frames: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    pub device_frames: u64,
    pub audio_frames: u64,
    pub underrun_frames: u64,
    pub eof_silence_frames: u64,
    pub dropped_spans: u64,
    pub buffering_frames: u64,
    pub paused_frames: u64,
    pub stopped_frames: u64,
}

pub struct Output {
    pcm: Consumer<Block>,
    spans: Producer<ScheduledSpan>,
    epoch: u64,
    generation: u64,
    block: Block,
    offset: usize,
    ended: bool,
    stats: RenderStats,
}

pub fn audition(
    blocks: usize,
    span_capacity: usize,
    epoch: u64,
    generation: u64,
) -> (Feed, Output, Consumer<ScheduledSpan>) {
    let (writer, reader) = RingBuffer::new(blocks);
    let (span_writer, span_reader) = RingBuffer::new(span_capacity);
    (
        Feed {
            pcm: writer,
            finished: false,
        },
        Output {
            pcm: reader,
            spans: span_writer,
            epoch,
            generation,
            block: Block::EMPTY,
            offset: 0,
            ended: false,
            stats: RenderStats::default(),
        },
        span_reader,
    )
}

impl Output {
    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    /// Each iteration writes at least one requested frame or ends the callback.
    /// Call only after preroll. The coordinator owns setup and destruction.
    pub fn render(&mut self, target: &mut [StereoFrame]) {
        let mut written = 0;
        while written < target.len() && !self.ended {
            if self.offset == self.block.len {
                let Ok(block) = self.pcm.pop() else { break };
                self.block = block;
                self.offset = 0;
                if block.len == 0 {
                    self.ended = true;
                    break;
                }
            }

            let (source, contiguous) = self.block.span(self.offset);
            let count = (target.len() - written)
                .min(self.block.len - self.offset)
                .min(contiguous);
            target[written..written + count]
                .copy_from_slice(&self.block.frames[self.offset..self.offset + count]);
            let span = ScheduledSpan {
                epoch: self.epoch,
                generation: self.generation,
                device_frame: self.stats.device_frames + written as u64,
                source,
                frames: count,
            };
            if self.spans.push(span).is_err() {
                self.stats.dropped_spans += 1;
            }
            self.stats.audio_frames += count as u64;
            self.offset += count;
            written += count;
        }

        target[written..].fill([0.0; 2]);
        let silence = (target.len() - written) as u64;
        if self.ended {
            self.stats.eof_silence_frames += silence;
        } else {
            self.stats.underrun_frames += silence;
        }
        self.stats.device_frames += target.len() as u64;
    }
}
