//! Two fixed PCM queues. The producer owns writes, the callback owns reads.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
};

use rtrb::{Consumer, Producer, RingBuffer};
use vasilka_core::StereoFrame;

use crate::{BLOCK_FRAMES, Block, Feed, RenderStats, ScheduledSpan};

const FREE: u8 = 0;
const FILLING: u8 = 1;
const READY: u8 = 2;
const ACTIVE: u8 = 3;
const RETIRED: u8 = 4;
const DRAIN: u8 = 5;
pub const SLOT_COUNT: usize = 2;
const DRAIN_BLOCKS_PER_RENDER: usize = 64;

struct SlotState {
    phase: AtomicU8,
    generation: AtomicU64,
    smooth_start: AtomicBool,
    eof: AtomicBool,
}

impl SlotState {
    fn new() -> Self {
        Self {
            phase: AtomicU8::new(FREE),
            generation: AtomicU64::new(0),
            smooth_start: AtomicBool::new(false),
            eof: AtomicBool::new(false),
        }
    }
}

struct Shared {
    slots: [SlotState; SLOT_COUNT],
    intent: AtomicU64,
    paused: AtomicBool,
    gain: AtomicU32,
    completed: AtomicU64,
    active: AtomicU64,
}

#[derive(Clone)]
pub struct Control(Arc<Shared>);

impl Control {
    /// Generations are positive and strictly increasing. The low bit denotes Stop.
    pub fn request(&self, generation: u64, stop: bool) {
        assert!((1..=u64::MAX / 2).contains(&generation));
        self.0
            .intent
            .store(generation * 2 + u64::from(stop), Ordering::Release);
    }

    pub fn generation(&self) -> u64 {
        self.0.intent.load(Ordering::Acquire) / 2
    }

    pub fn pause(&self, paused: bool) {
        self.0.paused.store(paused, Ordering::Release);
    }

    pub fn gain(&self, linear: f32) {
        if linear.is_finite() {
            self.0
                .gain
                .store(linear.clamp(0.0, 1.0).to_bits(), Ordering::Release);
        }
    }

    pub fn active(&self) -> u64 {
        self.0.active.load(Ordering::Acquire)
    }

    pub fn completed(&self) -> u64 {
        self.0.completed.load(Ordering::Acquire)
    }
}

pub struct ProducerSlots {
    shared: Arc<Shared>,
    feeds: [Feed; SLOT_COUNT],
}

impl ProducerSlots {
    pub fn reserve(&mut self, generation: u64, smooth_start: bool) -> Option<usize> {
        let index = self
            .shared
            .slots
            .iter()
            .position(|state| state.phase.load(Ordering::Acquire) == FREE)?;
        let state = &self.shared.slots[index];
        debug_assert_eq!(
            self.feeds[index].free_blocks(),
            self.feeds[index].pcm.buffer().capacity()
        );
        self.feeds[index].finished = false;
        state.eof.store(false, Ordering::Relaxed);
        state.smooth_start.store(smooth_start, Ordering::Relaxed);
        state.generation.store(generation, Ordering::Relaxed);
        state.phase.store(FILLING, Ordering::Release);
        Some(index)
    }

    pub fn writable(&self, index: usize) -> bool {
        matches!(
            self.shared.slots[index].phase.load(Ordering::Acquire),
            FILLING | READY | ACTIVE
        )
    }

    pub fn feed(&mut self, index: usize) -> &mut Feed {
        &mut self.feeds[index]
    }

    pub fn publish(&self, index: usize) {
        let state = &self.shared.slots[index];
        if state.phase.load(Ordering::Acquire) == FILLING {
            state.phase.store(READY, Ordering::Release);
        }
    }

    pub fn finish(&mut self, index: usize) -> bool {
        let finished = self.feeds[index].try_finish();
        if finished {
            self.shared.slots[index].eof.store(true, Ordering::Release);
        }
        finished
    }

    pub fn abandon_unpublished(&self, index: usize) {
        let state = &self.shared.slots[index];
        assert_eq!(state.phase.load(Ordering::Acquire), FILLING);
        state.phase.store(DRAIN, Ordering::Release);
    }

    pub fn acknowledge_retired(&self) {
        for slot in &self.shared.slots {
            if slot.phase.load(Ordering::Acquire) == RETIRED {
                slot.phase.store(DRAIN, Ordering::Release);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Voice {
    slot: usize,
    generation: u64,
    block: Block,
    offset: usize,
    refilling: bool,
}

#[derive(Clone, Copy)]
struct Ramp {
    value: f32,
    target: f32,
    step: f32,
    left: usize,
}

impl Ramp {
    const UNITY: Self = Self {
        value: 1.0,
        target: 1.0,
        step: 0.0,
        left: 0,
    };

    fn to(&mut self, target: f32, frames: usize) {
        self.target = target;
        self.step = (target - self.value) / frames as f32;
        self.left = frames;
    }

    fn next(&mut self) -> f32 {
        let value = self.value;
        if self.left != 0 {
            self.left -= 1;
            self.value = if self.left == 0 {
                self.target
            } else {
                self.value + self.step
            };
        }
        value
    }
}

pub struct Renderer {
    shared: Arc<Shared>,
    readers: [Consumer<Block>; SLOT_COUNT],
    spans: Producer<ScheduledSpan>,
    active: Option<Voice>,
    epoch: u64,
    stats: RenderStats,
    switch_frames: usize,
    ramp_frames: usize,
    preroll_blocks: usize,
    fade_out: usize,
    fade_in: Ramp,
    gain: Ramp,
    last_sample: StereoFrame,
    tail: StereoFrame,
    tail_left: usize,
    was_paused: bool,
}

pub fn preroll(rate: u32, period_frames: usize) -> usize {
    let blocks = (rate as usize / 4).div_ceil(BLOCK_FRAMES).max(4);
    (period_frames
        .saturating_mul(2)
        .max(rate as usize * 30 / 1000))
    .div_ceil(BLOCK_FRAMES)
    .clamp(1, blocks - 1)
}

pub fn transport(
    rate: u32,
    epoch: u64,
    period_frames: usize,
    span_capacity: usize,
) -> (Control, ProducerSlots, Renderer, Consumer<ScheduledSpan>) {
    let blocks = (rate as usize / 4).div_ceil(BLOCK_FRAMES).max(4);
    let preroll_blocks = preroll(rate, period_frames);
    let shared = Arc::new(Shared {
        slots: std::array::from_fn(|_| SlotState::new()),
        intent: AtomicU64::new(0),
        paused: AtomicBool::new(false),
        gain: AtomicU32::new(1.0_f32.to_bits()),
        completed: AtomicU64::new(0),
        active: AtomicU64::new(0),
    });
    let [(tx0, rx0), (tx1, rx1)] = std::array::from_fn(|_| {
        let (mut writer, mut reader) = RingBuffer::new(blocks);
        for _ in 0..blocks {
            assert!(writer.push(Block::EMPTY).is_ok());
        }
        reader
            .read_chunk(blocks)
            .expect("initialized PCM slot")
            .commit_all();
        (writer, reader)
    });
    let (writer, reader) = RingBuffer::new(span_capacity);
    (
        Control(Arc::clone(&shared)),
        ProducerSlots {
            shared: Arc::clone(&shared),
            feeds: [tx0, tx1].map(|pcm| Feed {
                pcm,
                finished: false,
            }),
        },
        Renderer {
            shared,
            readers: [rx0, rx1],
            spans: writer,
            active: None,
            epoch,
            stats: RenderStats::default(),
            switch_frames: (rate as usize * 12 / 1000).max(1),
            ramp_frames: (rate as usize * 5 / 1000).max(1),
            preroll_blocks,
            fade_out: 0,
            fade_in: Ramp::UNITY,
            gain: Ramp::UNITY,
            last_sample: [0.0; 2],
            tail: [0.0; 2],
            tail_left: 0,
            was_paused: false,
        },
        reader,
    )
}

impl Renderer {
    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    pub fn low_pcm_reserve(&self) -> bool {
        let intent = self.shared.intent.load(Ordering::Acquire);
        if intent < 2 || intent & 1 != 0 || self.shared.paused.load(Ordering::Acquire) {
            return false;
        }
        let generation = intent / 2;
        self.active.as_ref().map_or_else(
            || self.shared.completed.load(Ordering::Acquire) != generation,
            |voice| {
                voice.generation != generation
                    || (!self.shared.slots[voice.slot].eof.load(Ordering::Acquire)
                        && self.readers[voice.slot].slots() < self.preroll_blocks)
            },
        )
    }

    pub fn render(&mut self, target: &mut [StereoFrame]) {
        let intent = self.shared.intent.load(Ordering::Acquire);
        let generation = intent / 2;
        let stop = intent & 1 != 0;
        let mut next = self.update_slots(generation, stop);
        let paused = !stop && self.shared.paused.load(Ordering::Acquire);
        let gain = f32::from_bits(self.shared.gain.load(Ordering::Acquire));
        if gain != self.gain.target {
            self.gain.to(gain, self.ramp_frames);
        }
        if paused && !self.was_paused {
            self.begin_silence();
        }
        if !paused && self.was_paused {
            self.fade_in.value = 0.0;
            self.fade_in.to(1.0, self.ramp_frames);
        }
        self.was_paused = paused;

        if paused {
            self.write_silence(target);
            self.stats.paused_frames += target.len() as u64;
            self.stats.device_frames += target.len() as u64;
            return;
        }

        let mut written = 0;
        while written < target.len() {
            if self.active.is_none()
                && let Some(slot) = next.take()
            {
                self.activate(slot, generation);
            }
            if self.active.is_none() {
                let silence = (target.len() - written) as u64;
                if stop || generation == 0 {
                    self.stats.stopped_frames += silence;
                } else if self.shared.completed.load(Ordering::Relaxed) == generation {
                    self.stats.eof_silence_frames += silence;
                } else {
                    self.stats.buffering_frames += silence;
                }
                self.write_silence(&mut target[written..]);
                break;
            }

            if self.fade_out == 0 && (stop || next.is_some()) {
                self.fade_out = self.switch_frames;
            }
            let Some(voice) = self.active.as_mut() else {
                break;
            };
            let slot = voice.slot;
            if voice.refilling {
                if self.readers[slot].slots() >= self.preroll_blocks
                    || self.shared.slots[slot].eof.load(Ordering::Acquire)
                {
                    voice.refilling = false;
                    self.fade_in.value = 0.0;
                    self.fade_in.to(1.0, self.ramp_frames);
                    self.tail_left = 0;
                } else if self.fade_out != 0 {
                    self.retire(false);
                    continue;
                } else {
                    self.starvation(&mut target[written..]);
                    break;
                }
            }

            if voice.offset == voice.block.len {
                let Ok(block) = self.readers[slot].pop() else {
                    if self.fade_out != 0 {
                        self.begin_silence();
                        self.retire(false);
                        continue;
                    }
                    voice.refilling = true;
                    self.begin_silence();
                    self.starvation(&mut target[written..]);
                    break;
                };
                if block.len == 0 {
                    self.retire(self.fade_out == 0);
                    continue;
                }
                voice.block = block;
                voice.offset = 0;
            }

            let (source, contiguous) = voice.block.span(voice.offset);
            let remaining = (target.len() - written)
                .min(voice.block.len - voice.offset)
                .min(contiguous);
            let retiring = self.fade_out != 0;
            let count = if retiring {
                remaining.min(self.fade_out)
            } else {
                remaining
            };
            for (dst, frame) in target[written..written + count]
                .iter_mut()
                .zip(&voice.block.frames[voice.offset..voice.offset + count])
            {
                let gain = self.gain.next()
                    * self.fade_in.next()
                    * if self.fade_out == 0 {
                        1.0
                    } else {
                        let gain = self.fade_out as f32 / self.switch_frames as f32;
                        self.fade_out -= 1;
                        gain
                    };
                *dst = frame.map(|sample| sample * gain);
                self.last_sample = *dst;
            }
            let span = ScheduledSpan {
                epoch: self.epoch,
                generation: voice.generation,
                device_frame: self.stats.device_frames + written as u64,
                source,
                frames: count,
            };
            if self.spans.push(span).is_err() {
                self.stats.dropped_spans += 1;
            }
            voice.offset += count;
            written += count;
            self.stats.audio_frames += count as u64;
            if retiring && self.fade_out == 0 {
                self.retire(false);
            }
        }
        self.stats.device_frames += target.len() as u64;
    }

    fn update_slots(&mut self, generation: u64, stop: bool) -> Option<usize> {
        let mut next = None;
        for (index, slot) in self.shared.slots.iter().enumerate() {
            match slot.phase.load(Ordering::Acquire) {
                DRAIN => {
                    let reader = &mut self.readers[index];
                    let count = reader.slots().min(DRAIN_BLOCKS_PER_RENDER);
                    if let Ok(chunk) = reader.read_chunk(count) {
                        chunk.commit_all();
                    }
                    if reader.slots() == 0 {
                        slot.phase.store(FREE, Ordering::Release);
                    }
                }
                READY => {
                    let ready = slot.generation.load(Ordering::Relaxed);
                    if !stop && ready == generation {
                        next = Some(index);
                    } else if ready < generation || stop && ready == generation {
                        slot.phase.store(RETIRED, Ordering::Release);
                    }
                }
                _ => {}
            }
        }
        next
    }

    fn activate(&mut self, slot: usize, generation: u64) {
        let state = &self.shared.slots[slot];
        self.fade_in = Ramp::UNITY;
        if state.smooth_start.load(Ordering::Relaxed) {
            self.fade_in.value = 0.0;
            self.fade_in.to(1.0, self.ramp_frames);
        }
        self.tail_left = 0;
        self.shared.active.store(generation, Ordering::Release);
        state.phase.store(ACTIVE, Ordering::Release);
        self.active = Some(Voice {
            slot,
            generation,
            block: Block::EMPTY,
            offset: 0,
            refilling: false,
        });
    }

    fn retire(&mut self, completed: bool) {
        if let Some(voice) = self.active.take() {
            if completed {
                self.shared
                    .completed
                    .store(voice.generation, Ordering::Release);
            }
            self.shared.slots[voice.slot]
                .phase
                .store(RETIRED, Ordering::Release);
        }
        self.shared.active.store(0, Ordering::Release);
        self.fade_out = 0;
    }

    fn begin_silence(&mut self) {
        self.tail = self.last_sample;
        self.last_sample = [0.0; 2];
        self.tail_left = self.ramp_frames;
    }

    fn write_silence(&mut self, target: &mut [StereoFrame]) {
        let count = target.len().min(self.tail_left);
        for dst in &mut target[..count] {
            let gain = self.tail_left as f32 / self.ramp_frames as f32;
            *dst = self.tail.map(|sample| sample * gain);
            self.tail_left -= 1;
        }
        target[count..].fill([0.0; 2]);
    }

    fn starvation(&mut self, target: &mut [StereoFrame]) {
        self.stats.underrun_frames += target.len() as u64;
        self.write_silence(target);
    }
}
