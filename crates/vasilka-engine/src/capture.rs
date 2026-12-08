//! Bounded input transport. The writer owns files and consumes ready blocks.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
};

use rtrb::{Consumer, Producer, RingBuffer};
use vasilka_core::StereoFrame;

use crate::BLOCK_FRAMES;

const WAIT: u8 = 0;
const START: u8 = 1;
const PAUSE: u8 = 2;

struct State {
    mode: AtomicU8,
    threshold: AtomicU32,
    peak: AtomicU32,
    frames: AtomicU64,
    lost: AtomicU64,
    ended: AtomicBool,
}

#[derive(Clone)]
pub struct CaptureControl(Arc<State>);

impl CaptureControl {
    pub fn arm(&self, threshold: f32) {
        self.0
            .threshold
            .store(threshold.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.0.mode.store(WAIT, Ordering::Release);
    }

    pub fn start(&self) {
        self.0.mode.store(START, Ordering::Release);
    }

    pub fn pause(&self) {
        self.0.mode.store(PAUSE, Ordering::Release);
    }

    pub fn ended(&self) -> bool {
        self.0.ended.load(Ordering::Acquire)
    }
    pub fn frames(&self) -> u64 {
        self.0.frames.load(Ordering::Acquire)
    }
    pub fn lost(&self) -> u64 {
        self.0.lost.load(Ordering::Acquire)
    }
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.0.peak.load(Ordering::Relaxed))
    }
}

pub struct InputBlock {
    pcm: [StereoFrame; BLOCK_FRAMES],
    count: usize,
    pub new_take: bool,
    pub input_frame: u64,
}

impl InputBlock {
    pub fn frames(&self) -> &[StereoFrame] {
        &self.pcm[..self.count]
    }
}

pub struct Input {
    state: Arc<State>,
    writer: Producer<InputBlock>,
    max_frames: u64,
    recorded: u64,
    input_frame: u64,
    running: bool,
    new_take: bool,
}

pub fn capture(blocks: usize, max_frames: u64) -> (CaptureControl, Input, Consumer<InputBlock>) {
    let (writer, reader) = RingBuffer::new(blocks);
    let state = Arc::new(State {
        mode: AtomicU8::new(PAUSE),
        threshold: AtomicU32::new(0.001_f32.to_bits()),
        peak: AtomicU32::new(0),
        frames: AtomicU64::new(0),
        lost: AtomicU64::new(0),
        ended: AtomicBool::new(false),
    });
    let control = CaptureControl(Arc::clone(&state));
    (
        control,
        Input {
            state,
            writer,
            max_frames,
            recorded: 0,
            input_frame: 0,
            running: false,
            new_take: true,
        },
        reader,
    )
}

impl Input {
    pub fn push(&mut self, input: &[StereoFrame]) {
        let start = self.input_frame;
        self.input_frame += input.len() as u64;
        if self.state.ended.load(Ordering::Relaxed) {
            return;
        }

        let peak = input
            .as_flattened()
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        self.state.peak.store(peak.to_bits(), Ordering::Relaxed);
        let mode = self.state.mode.load(Ordering::Acquire);
        if mode == PAUSE {
            self.running = false;
            self.new_take = true;
            return;
        }
        let mut offset = 0;
        if !self.running && mode == WAIT {
            let threshold = f32::from_bits(self.state.threshold.load(Ordering::Relaxed));
            let Some(trigger) = input
                .iter()
                .position(|[left, right]| left.abs().max(right.abs()) >= threshold)
            else {
                return;
            };
            offset = trigger;
        }
        self.running = true;

        for data in input[offset..].chunks(BLOCK_FRAMES) {
            let count = data.len().min((self.max_frames - self.recorded) as usize);
            if count == 0 {
                break;
            }
            let mut pcm = [[0.0; 2]; BLOCK_FRAMES];
            pcm[..count].copy_from_slice(&data[..count]);
            let block = InputBlock {
                pcm,
                count,
                new_take: self.new_take,
                input_frame: start + offset as u64,
            };
            if self.writer.push(block).is_err() {
                let lost = (input.len() - offset) as u64;
                self.state.lost.fetch_add(lost, Ordering::Release);
                self.state.ended.store(true, Ordering::Release);
                return;
            }
            self.new_take = false;
            self.recorded += count as u64;
            offset += count;
            self.state.frames.store(self.recorded, Ordering::Release);
        }
        if self.recorded == self.max_frames {
            self.state.ended.store(true, Ordering::Release);
        }
    }
}
