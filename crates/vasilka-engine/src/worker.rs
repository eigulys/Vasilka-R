//! File-backed PCM production. Decoders and cache never enter the callback.
use std::{
    collections::VecDeque,
    error::Error,
    fs, io,
    num::NonZeroU32,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

use vasilka_core::{FrameMap, SourceFrame, StereoFrame};
use vasilka_media::{Envelopes, PcmSource, PlaybackSource, envelope_frame};

use crate::{
    BLOCK_FRAMES, RepeatBlock,
    transport::{Control, ProducerSlots, SLOT_COUNT, preroll},
};

const CLIP_BYTES: usize = 2 * 1024 * 1024;
const CACHE_BYTES: usize = 32 * 1024 * 1024;
const CACHE_ENTRIES: usize = 128;

#[derive(Clone, Debug)]
pub struct Request {
    pub file: PathBuf,
    pub start: u64,
    pub end: Option<u64>,
    pub repeat_from: Option<u64>,
    pub smooth_start: bool,
    pub cache: bool,
    pub skip_silence: bool,
    pub semitones: i8,
    pub envelopes: Option<Arc<LiveEnvelopes>>,
}

/// The editor publishes snapshots and the PCM worker reads them between blocks.
#[derive(Debug, Default)]
pub struct LiveEnvelopes(Mutex<Arc<Envelopes>>);

impl LiveEnvelopes {
    pub fn set(&self, curves: &Envelopes) {
        let curves = Arc::new(curves.clone());
        if let Ok(mut current) = self.0.lock() {
            *current = curves;
        }
    }
}

pub struct Worker {
    pending: Arc<Mutex<Option<(u64, Request)>>>,
    shutdown: Arc<AtomicBool>,
    control: Control,
    thread: Option<JoinHandle<()>>,
    errors: mpsc::Receiver<(u64, String)>,
    next: u64,
}

impl Worker {
    pub fn spawn(
        control: Control,
        slots: ProducerSlots,
        rate: NonZeroU32,
        period_frames: usize,
    ) -> io::Result<Self> {
        let pending = Arc::new(Mutex::new(None));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (sender, errors) = mpsc::sync_channel(16);
        let mut feeder = Feeder {
            pending: Arc::clone(&pending),
            shutdown: Arc::clone(&shutdown),
            control: control.clone(),
            slots,
            jobs: std::array::from_fn(|_| None),
            rate,
            preroll: preroll(rate.get(), period_frames),
            high: (rate.get() as usize * 200 / 1000)
                .div_ceil(BLOCK_FRAMES)
                .max(preroll(rate.get(), period_frames)),
            cache: Cache::default(),
            errors: sender,
        };
        let thread = thread::Builder::new()
            .name("vasilka-pcm".into())
            .spawn(move || {
                #[cfg(windows)]
                let priority = audio_thread_priority::promote_current_thread_to_real_time(
                    period_frames as u32,
                    rate.get(),
                );
                feeder.process();
                #[cfg(windows)]
                if let Ok(priority) = priority {
                    let _ = audio_thread_priority::demote_current_thread_from_real_time(priority);
                }
            })?;
        Ok(Self {
            pending,
            shutdown,
            control,
            thread: Some(thread),
            errors,
            next: 0,
        })
    }

    pub fn play(&mut self, request: Request) -> u64 {
        self.next += 1;
        if let Ok(mut pending) = self.pending.lock() {
            *pending = Some((self.next, request));
            self.control.pause(false);
            self.control.request(self.next, false);
        }
        self.next
    }

    pub fn stop(&mut self) {
        self.next += 1;
        if let Ok(mut pending) = self.pending.lock() {
            pending.take();
            self.control.request(self.next, true);
            self.control.pause(false);
        }
    }

    pub fn error(&self) -> Option<(u64, String)> {
        self.errors.try_recv().ok()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Feeder {
    pending: Arc<Mutex<Option<(u64, Request)>>>,
    shutdown: Arc<AtomicBool>,
    control: Control,
    slots: ProducerSlots,
    jobs: [Option<Job>; SLOT_COUNT],
    rate: NonZeroU32,
    preroll: usize,
    high: usize,
    cache: Cache,
    errors: mpsc::SyncSender<(u64, String)>,
}

impl Feeder {
    fn process(&mut self) {
        while !self.shutdown.load(Ordering::Acquire) {
            self.slots.acknowledge_retired();
            for index in 0..SLOT_COUNT {
                let Some(job) = self.jobs[index].as_mut() else {
                    continue;
                };
                if !self.slots.writable(index) {
                    self.jobs[index] = None;
                    continue;
                }
                if !job.published && self.control.generation() != job.generation {
                    self.slots.abandon_unpublished(index);
                    self.jobs[index] = None;
                    continue;
                }
                if let Err(error) = Self::fill(&mut self.slots, index, job, self.preroll, self.high)
                {
                    let _ = self.errors.try_send((job.generation, error.to_string()));
                    if job.published {
                        job.ended = true;
                    } else {
                        self.slots.abandon_unpublished(index);
                        self.jobs[index] = None;
                    }
                }
            }

            // Hold the mutex only while moving the request.
            let request = self.pending.lock().ok().and_then(|mut pending| {
                let (generation, request) = pending.as_ref()?;
                let index = self.slots.reserve(*generation, request.smooth_start)?;
                pending
                    .take()
                    .map(|(generation, request)| (index, generation, request))
            });
            if let Some((index, generation, request)) = request {
                let control = self.control.clone();
                let shutdown = self.shutdown.clone();
                let cancelled =
                    || shutdown.load(Ordering::Acquire) || control.generation() != generation;
                match Job::open(generation, request, self.rate, &mut self.cache, &cancelled) {
                    Ok(job) => self.jobs[index] = Some(job),
                    Err(error) => {
                        self.slots.abandon_unpublished(index);
                        if !cancelled() {
                            let _ = self.errors.try_send((generation, error.to_string()));
                        }
                    }
                }
                continue;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn fill(
        slots: &mut ProducerSlots,
        index: usize,
        job: &mut Job,
        preroll: usize,
        high: usize,
    ) -> Result<(), Box<dyn Error>> {
        if job.finished {
            return Ok(());
        }
        let capacity = slots.feed(index).pcm.buffer().capacity();
        let queued = capacity - slots.feed(index).free_blocks();
        let budget = high
            .saturating_sub(queued)
            .min(slots.feed(index).free_blocks());
        let mut scratch = [[0.0; 2]; BLOCK_FRAMES];
        for _ in 0..budget {
            if job.ended {
                job.finished = slots.finish(index);
                break;
            }
            let (count, start, repeat) = job.read(&mut scratch)?;
            if count == 0 {
                job.ended = true;
                job.finished = slots.finish(index);
                break;
            }
            job.modulate(&mut scratch[..count], start, repeat);
            if !slots
                .feed(index)
                .try_push_block(start, &scratch[..count], repeat)
            {
                return Err(io::Error::other("PCM block publication failed").into());
            }
            if !job.published && capacity - slots.feed(index).free_blocks() >= preroll {
                slots.publish(index);
                job.published = true;
            }
        }
        let queued = capacity - slots.feed(index).free_blocks();
        if !job.published && (queued >= preroll || job.finished) {
            slots.publish(index);
            job.published = true;
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    path: PathBuf,
    length: u64,
    modified: SystemTime,
    start: u64,
    end: u64,
    rate: NonZeroU32,
}

#[derive(Default)]
struct Cache {
    clips: VecDeque<(CacheKey, Arc<[StereoFrame]>)>,
    bytes: usize,
}

impl Cache {
    fn get(&mut self, key: &CacheKey) -> Option<Arc<[StereoFrame]>> {
        let index = self
            .clips
            .iter()
            .position(|(existing, _)| existing == key)?;
        let clip = self.clips.remove(index)?;
        let pcm = Arc::clone(&clip.1);
        self.clips.push_front(clip);
        Some(pcm)
    }

    fn insert(&mut self, key: CacheKey, pcm: Arc<[StereoFrame]>) {
        self.bytes += std::mem::size_of_val(pcm.as_ref());
        self.clips.push_front((key, pcm));
        while self.bytes > CACHE_BYTES || self.clips.len() > CACHE_ENTRIES {
            if let Some((_, pcm)) = self.clips.pop_back() {
                self.bytes -= std::mem::size_of_val(pcm.as_ref());
            }
        }
    }
}

enum Input {
    Stream(Box<PlaybackSource>),
    Ram(Arc<[StereoFrame]>),
}

struct Job {
    input: Input,
    generation: u64,
    published: bool,
    ended: bool,
    finished: bool,
    map: FrameMap,
    position: u64,
    repeat_from: Option<u64>,
    end: Option<u64>,
    expected: Option<u64>,
    fade: u64,
    original_frames: u64,
    modulation: Option<(Arc<LiveEnvelopes>, Arc<Envelopes>)>,
}

impl Job {
    fn open(
        generation: u64,
        mut request: Request,
        device_rate: NonZeroU32,
        cache: &mut Cache,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, Box<dyn Error>> {
        let mut source = PcmSource::open(&request.file)?;
        let info = source.info();
        let source_rate = NonZeroU32::new(info.sample_rate)
            .ok_or_else(|| io::Error::other("zero source rate"))?;
        let end = request.end.or(info.frames);
        if end.is_some_and(|end| {
            request.start >= end || info.frames.is_some_and(|length| end > length)
        }) || request
            .repeat_from
            .is_some_and(|start| end.is_none_or(|end| start >= end))
        {
            return Err(io::Error::other("invalid playback range").into());
        }
        if request.skip_silence {
            let at = first_audible(&mut source, request.start, end, cancelled)?;
            if at != request.start {
                request.start = at;
            }
        }
        let speed = 2.0_f64.powf(f64::from(request.semitones) / 12.0);
        let rate = NonZeroU32::new((f64::from(device_rate.get()) / speed).round().max(1.0) as u32)
            .unwrap();
        let expected = end
            .map(|end| {
                u64::try_from(
                    ((end - request.start) as u128 * rate.get() as u128)
                        .div_ceil(source_rate.get() as u128),
                )
            })
            .transpose()?;
        let key = if request.cache
            && request
                .repeat_from
                .is_none_or(|repeat| repeat == request.start)
            && expected.is_some_and(|frames| {
                frames <= (CLIP_BYTES / std::mem::size_of::<StereoFrame>()) as u64
            }) {
            let metadata = fs::metadata(&request.file)?;
            metadata
                .modified()
                .ok()
                .zip(end)
                .map(|(modified, end)| CacheKey {
                    path: request.file.clone(),
                    length: metadata.len(),
                    modified,
                    start: request.start,
                    end,
                    rate,
                })
        } else {
            None
        };
        let input = match key {
            Some(key) => {
                let pcm = if let Some(pcm) = cache.get(&key) {
                    pcm
                } else {
                    let frames = expected.unwrap_or(0) as usize;
                    let mut pcm = vec![[0.0; 2]; frames];
                    let mut source = PlaybackSource::new(source, request.start, end, rate)?;
                    if source.read(&mut pcm)? != frames {
                        return Err(io::Error::other(
                            "cached clip ended before its declared length",
                        )
                        .into());
                    }
                    let pcm = Arc::<[StereoFrame]>::from(pcm);
                    let metadata = fs::metadata(&key.path)?;
                    if metadata.len() == key.length
                        && metadata.modified().ok() == Some(key.modified)
                    {
                        cache.insert(key, Arc::clone(&pcm));
                    }
                    pcm
                };
                Input::Ram(pcm)
            }
            None if request.repeat_from == Some(request.start)
                && expected.is_some_and(|frames| frames < BLOCK_FRAMES as u64) =>
            {
                let mut pcm = vec![[0.0; 2]; expected.unwrap_or(0) as usize];
                let mut source = PlaybackSource::new(source, request.start, end, rate)?;
                if source.read(&mut pcm)? != pcm.len() {
                    return Err(
                        io::Error::other("short loop ended before its declared length").into(),
                    );
                }
                Input::Ram(Arc::from(pcm))
            }
            None => Input::Stream(Box::new(PlaybackSource::new(
                source,
                request.start,
                end,
                rate,
            )?)),
        };

        Ok(Self {
            input,
            generation,
            published: false,
            ended: false,
            finished: false,
            map: FrameMap::new(SourceFrame(request.start), source_rate, rate),
            position: 0,
            repeat_from: request.repeat_from,
            end,
            expected,
            fade: (device_rate.get() as u64 * 5 / 1000).max(1),
            original_frames: info.frames.or(end).unwrap_or(0),
            modulation: request.envelopes.map(|control| (control, Arc::default())),
        })
    }

    fn modulate(
        &mut self,
        output: &mut [StereoFrame],
        first: FrameMap,
        repeat: Option<RepeatBlock>,
    ) {
        let Some((control, curves)) = &mut self.modulation else {
            return;
        };
        if let Ok(latest) = control.0.try_lock()
            && !Arc::ptr_eq(&latest, curves)
        {
            *curves = Arc::clone(&latest);
        }
        if self.original_frames < 2 || curves.iter().all(Vec::is_empty) {
            return;
        }
        let (source, device) = first.source_step();
        let denominator = (self.original_frames - 1) as f64;
        let step = f64::from(source.get()) / f64::from(device.get());
        let offset = |map: FrameMap| {
            let (phase, rate) = map.phase();
            map.frame.0 as f64 + f64::from(phase) / f64::from(rate.get())
        };
        let start = offset(first);
        let repeat = repeat.map(|repeat| (repeat.lead, repeat.period, offset(repeat.start)));
        let mut cursors = [0; 3];
        for (index, frame) in output.iter_mut().enumerate() {
            let at = match repeat {
                Some((lead, period, wrap)) if index >= lead => {
                    wrap + (index - lead).rem_euclid(period) as f64 * step
                }
                _ => start + index as f64 * step,
            };
            envelope_frame(
                frame,
                curves,
                (at / denominator).clamp(0.0, 1.0) as f32,
                &mut cursors,
            );
        }
    }

    fn read(
        &mut self,
        output: &mut [StereoFrame],
    ) -> Result<(usize, FrameMap, Option<RepeatBlock>), Box<dyn Error>> {
        if let Some(repeated) = self.read_short_loop(output) {
            return Ok(repeated);
        }
        let mut count = self.read_input(output)?;
        if count == 0
            && let Some(start) = self.repeat_from
        {
            let end = self
                .end
                .ok_or_else(|| io::Error::other("loop end is unknown"))?;
            let (source_rate, device_rate) = self.map.source_step();
            if let Input::Stream(source) = &mut self.input {
                source.restart(start, end)?;
                let size = ((end - start) as u128 * device_rate.get() as u128)
                    .div_ceil(source_rate.get() as u128);
                if size < BLOCK_FRAMES as u128 {
                    let mut pcm = vec![[0.0; 2]; size as usize];
                    if source.read(&mut pcm)? != pcm.len() {
                        return Err(io::Error::other(
                            "short loop ended before its declared length",
                        )
                        .into());
                    }
                    self.input = Input::Ram(Arc::from(pcm));
                }
            }
            self.map = FrameMap::new(SourceFrame(start), source_rate, device_rate);
            self.position = 0;
            if let Some(repeated) = self.read_short_loop(output) {
                return Ok(repeated);
            }
            count = self.read_input(output)?;
            if count == 0 {
                return Err(io::Error::other("loop contains no PCM").into());
            }
        }
        let map = self
            .map
            .advance(self.position)
            .ok_or_else(|| io::Error::other("source position overflow"))?;
        if self.repeat_from.is_none()
            && let Some(end) = self.expected
        {
            let fade = self.fade.min(end.saturating_sub(1));
            if fade != 0 {
                for (index, frame) in output[..count].iter_mut().enumerate() {
                    let remaining = end.saturating_sub(self.position + index as u64 + 1);
                    if remaining < fade {
                        *frame = frame.map(|sample| sample * (remaining as f32 / fade as f32));
                    }
                }
            }
        }
        self.position += count as u64;
        Ok((count, map, None))
    }

    fn read_short_loop(
        &mut self,
        output: &mut [StereoFrame],
    ) -> Option<(usize, FrameMap, Option<RepeatBlock>)> {
        let Input::Ram(pcm) = &self.input else {
            return None;
        };
        if self.repeat_from.is_none() || pcm.is_empty() || pcm.len() >= BLOCK_FRAMES {
            return None;
        }
        let phase = self.position as usize % pcm.len();
        let start = self.map.advance(phase as u64)?;
        for (index, frame) in output.iter_mut().enumerate() {
            *frame = pcm[(phase + index) % pcm.len()];
        }
        self.position = ((phase + output.len()) % pcm.len()) as u64;
        Some((
            output.len(),
            start,
            Some(RepeatBlock {
                lead: pcm.len() - phase,
                period: pcm.len(),
                start: self.map,
            }),
        ))
    }

    fn read_input(&mut self, output: &mut [StereoFrame]) -> Result<usize, Box<dyn Error>> {
        match &mut self.input {
            Input::Stream(source) => source.read(output),
            Input::Ram(pcm) => {
                let remaining = &pcm[self.position as usize..];
                let count = output.len().min(remaining.len());
                output[..count].copy_from_slice(&remaining[..count]);
                Ok(count)
            }
        }
    }
}

fn first_audible(
    source: &mut PcmSource,
    start: u64,
    end: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<u64, Box<dyn Error>> {
    source.seek_interleaved_cancellable(start, cancelled)?;
    let channels = source.info().channels.count();
    let mut buffer = vec![0.0; 4096 * channels];
    let mut at = start;
    while end.is_none_or(|end| at < end) {
        if cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        let request = end.map_or(4096, |end| (end - at).min(4096) as usize);
        let count = source.read_interleaved(&mut buffer[..request * channels])?;
        if count == 0 {
            break;
        }
        if let Some(position) = buffer[..count * channels]
            .chunks_exact(channels)
            .position(|frame| frame.iter().any(|sample| sample.abs() >= 0.001))
        {
            return Ok(at + position as u64);
        }
        at += count as u64;
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(repeat_from: Option<u64>) -> Job {
        Job {
            input: Input::Ram(Arc::from([[1.0; 2], [0.75; 2], [0.5; 2], [0.25; 2]])),
            generation: 1,
            published: false,
            ended: false,
            finished: false,
            map: FrameMap::same_rate(SourceFrame(30)),
            position: 0,
            repeat_from,
            end: Some(34),
            expected: Some(4),
            fade: 240,
            original_frames: 34,
            modulation: None,
        }
    }

    #[test]
    fn one_shot_keeps_its_attack_and_fades_its_tail() {
        let mut job = job(None);
        let mut pcm = [[0.0; 2]; 8];
        let (count, start, repeat) = job.read(&mut pcm).unwrap();
        assert_eq!(count, 4);
        assert_eq!(start.frame, SourceFrame(30));
        assert!(repeat.is_none());
        assert_eq!(pcm[..4], [[1.0; 2], [0.5; 2], [0.5 / 3.0; 2], [0.0; 2]]);
        assert_eq!(job.read(&mut pcm).unwrap().0, 0);
    }

    #[test]
    fn packs_short_loops_with_exact_source_wraps() {
        let mut job = job(Some(30));
        let mut pcm = [[0.0; 2]; 7];
        let (count, start, repeat) = job.read(&mut pcm).unwrap();
        let repeat = repeat.unwrap();
        assert_eq!(
            (count, start.frame, repeat.lead, repeat.period),
            (7, SourceFrame(30), 4, 4)
        );
        assert_eq!(
            pcm,
            [
                [1.0; 2], [0.75; 2], [0.5; 2], [0.25; 2], [1.0; 2], [0.75; 2], [0.5; 2]
            ]
        );
        let (_, start, repeat) = job.read(&mut pcm).unwrap();
        let repeat = repeat.unwrap();
        assert_eq!(
            (start.frame, repeat.lead, repeat.start.frame),
            (SourceFrame(33), 1, SourceFrame(30))
        );
    }

    #[test]
    fn live_envelope_uses_source_position_across_short_loop_wraps() {
        use vasilka_media::EnvelopePoint;
        let mut job = job(Some(30));
        let control = Arc::new(LiveEnvelopes::default());
        let positions = vec![
            EnvelopePoint {
                position: 0.0,
                value: 0.0,
                bend: 0.0,
            },
            EnvelopePoint {
                position: 1.0,
                value: 1.0,
                bend: 0.0,
            },
        ];
        control.set(&[positions, Vec::new(), Vec::new()]);
        job.modulation = Some((control, Arc::default()));
        let mut pcm = [[0.0; 2]; 8];
        let (count, map, repeat) = job.read(&mut pcm).unwrap();
        job.modulate(&mut pcm[..count], map, repeat);
        assert!((pcm[0][0] - 30.0 / 33.0).abs() < 1e-6);
        assert_eq!(pcm[0], pcm[4]);
        assert_eq!(pcm[3], pcm[7]);
    }
}
