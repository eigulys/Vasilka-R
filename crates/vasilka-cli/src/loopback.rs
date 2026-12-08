use std::{
    error::Error,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use cpal::{
    BufferSize, Device, ErrorKind, SampleFormat, Stream, StreamConfig,
    traits::{DeviceTrait, StreamTrait},
};
use rtrb::{Consumer, RingBuffer};
use vasilka_core::StereoFrame;

const WINDOW: usize = 1024;
const MATCH_SCORE: f64 = 0.9999;
const MIN_MEAN_SQUARE: f64 = 1e-8;
const CAPTURE_PADDING_SECONDS: usize = 2;

#[derive(Default)]
struct CaptureHealth {
    dropped: AtomicUsize,
    xruns: AtomicUsize,
    frames_seen: AtomicUsize,
    first_xrun_frame: AtomicUsize,
    last_xrun_frame: AtomicUsize,
    failed: AtomicBool,
    signal_ns: AtomicU64,
}

pub struct Capture {
    stream: Stream,
    ring: Consumer<StereoFrame>,
    frames: Vec<StereoFrame>,
    limit: usize,
    health: Arc<CaptureHealth>,
}

pub struct Recording {
    frames: Vec<StereoFrame>,
    dropped: usize,
    xruns: usize,
    xrun_frame_range: (usize, usize),
    failed: bool,
    pub signal_ns: Option<u64>,
}

impl Capture {
    /// With CPAL 0.18, opening input on this WASAPI render endpoint selects
    /// its shared loopback stream. No microphone device is opened.
    pub fn start(
        device: &Device,
        config: StreamConfig,
        format: SampleFormat,
        reference_frames: usize,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_buffered(
            device,
            config,
            format,
            reference_frames,
            BufferSize::Default,
        )
    }

    pub fn start_buffered(
        device: &Device,
        config: StreamConfig,
        format: SampleFormat,
        reference_frames: usize,
        buffer: BufferSize,
    ) -> Result<Self, Box<dyn Error>> {
        Self::open(device, config, format, reference_frames, buffer, None)
    }

    pub fn start_timestamped(
        device: &Device,
        config: StreamConfig,
        format: SampleFormat,
        reference_frames: usize,
    ) -> Result<Self, Box<dyn Error>> {
        Self::open(
            device,
            config,
            format,
            reference_frames,
            BufferSize::Default,
            Some(0.001),
        )
    }

    fn open(
        device: &Device,
        mut config: StreamConfig,
        format: SampleFormat,
        reference_frames: usize,
        buffer: BufferSize,
        threshold: Option<f32>,
    ) -> Result<Self, Box<dyn Error>> {
        let mix = device.default_output_config()?;
        if format != SampleFormat::F32
            || mix.sample_format() != format
            || config.channels != 2
            || mix.channels() != config.channels
            || mix.sample_rate() != config.sample_rate
        {
            return Err(
                io::Error::other("loopback requires the native stereo F32 mix format").into(),
            );
        }

        let rate = config.sample_rate as usize;
        let limit = reference_frames
            .checked_add(rate * CAPTURE_PADDING_SECONDS)
            .ok_or_else(|| io::Error::other("loopback frame budget overflow"))?;
        let mut frames = Vec::new();
        frames.try_reserve_exact(limit)?;
        config.buffer_size = buffer;
        let capacity = rate * 2;
        let (mut writer, mut ring) = RingBuffer::<StereoFrame>::new(capacity);
        writer
            .write_chunk(capacity)
            .expect("empty loopback ring")
            .commit_all();
        ring.read_chunk(capacity)
            .expect("initialized loopback ring")
            .commit_all();
        let health: Arc<CaptureHealth> = Arc::default();
        let data_health = Arc::clone(&health);
        let error_health = Arc::clone(&health);

        let stream = device.build_input_stream(
            config,
            move |data: &[f32], info| {
                let (input, _) = data.as_chunks::<2>();
                if let Some(threshold) = threshold
                    && data_health.signal_ns.load(Ordering::Relaxed) == 0
                    && let Some(index) = input
                        .iter()
                        .position(|[left, right]| left.abs().max(right.abs()) >= threshold)
                {
                    let ns = info.timestamp().capture.as_nanos()
                        + index as u128 * 1_000_000_000 / rate as u128;
                    if let Ok(ns) = u64::try_from(ns) {
                        data_health.signal_ns.store(ns, Ordering::Release);
                    }
                }
                let requested = input.len();
                let count = requested.min(writer.slots());
                if count != 0
                    && let Ok(mut chunk) = writer.write_chunk(count)
                {
                    let (first, second) = chunk.as_mut_slices();
                    for (dst, src) in first.iter_mut().chain(second.iter_mut()).zip(input) {
                        *dst = *src;
                    }
                    chunk.commit_all();
                }
                data_health
                    .frames_seen
                    .fetch_add(requested, Ordering::Relaxed);
                if requested > count {
                    data_health
                        .dropped
                        .fetch_add(requested - count, Ordering::Relaxed);
                }
            },
            move |error| match error.kind() {
                ErrorKind::Xrun => {
                    let at = error_health.frames_seen.load(Ordering::Relaxed);
                    if error_health.xruns.fetch_add(1, Ordering::Relaxed) == 0 {
                        error_health.first_xrun_frame.store(at, Ordering::Relaxed);
                    }
                    error_health.last_xrun_frame.store(at, Ordering::Relaxed);
                }
                ErrorKind::RealtimeDenied => {}
                _ => error_health.failed.store(true, Ordering::Release),
            },
            None,
        )?;
        stream.play()?;
        Ok(Self {
            stream,
            ring,
            frames,
            limit,
            health,
        })
    }

    pub fn collect(&mut self) {
        collect_pcm(&mut self.ring, &mut self.frames, self.limit, &self.health);
    }

    pub fn drain(&mut self, mut sink: impl FnMut(&[StereoFrame])) {
        if let Ok(chunk) = self.ring.read_chunk(self.ring.slots()) {
            let (first, second) = chunk.as_slices();
            sink(first);
            sink(second);
            chunk.commit_all();
        }
    }

    pub fn counters(&self) -> (usize, usize, bool) {
        (
            self.health.dropped.load(Ordering::Relaxed),
            self.health.xruns.load(Ordering::Relaxed),
            self.health.failed.load(Ordering::Acquire),
        )
    }

    pub fn finish(self) -> Recording {
        // The output's scheduled tail has already passed. Give capture time to
        // deliver the last packets before releasing its stream.
        thread::sleep(Duration::from_millis(100));
        let Self {
            stream,
            mut ring,
            mut frames,
            limit,
            health,
        } = self;
        drop(stream);
        collect_pcm(&mut ring, &mut frames, limit, &health);
        Recording {
            frames,
            dropped: health.dropped.load(Ordering::Relaxed),
            xruns: health.xruns.load(Ordering::Relaxed),
            xrun_frame_range: (
                health.first_xrun_frame.load(Ordering::Relaxed),
                health.last_xrun_frame.load(Ordering::Relaxed),
            ),
            failed: health.failed.load(Ordering::Acquire),
            signal_ns: Some(health.signal_ns.load(Ordering::Acquire)).filter(|&ns| ns != 0),
        }
    }
}

fn collect_pcm(
    ring: &mut Consumer<StereoFrame>,
    frames: &mut Vec<StereoFrame>,
    limit: usize,
    health: &CaptureHealth,
) {
    let count = ring.slots();
    if let Ok(chunk) = ring.read_chunk(count) {
        let mut room = limit - frames.len();
        let (first, second) = chunk.as_slices();
        for part in [first, second] {
            let count = room.min(part.len());
            frames.extend_from_slice(&part[..count]);
            room -= count;
            if count < part.len() {
                health
                    .dropped
                    .fetch_add(part.len() - count, Ordering::Relaxed);
            }
        }
        chunk.commit_all();
    }
}

impl Recording {
    pub fn report(&self, reference: Option<&[StereoFrame]>, rate: u32) {
        println!("loopback_captured_frames = {}", self.frames.len());
        println!("loopback_capture_dropped_frames = {}", self.dropped);
        println!("loopback_capture_xruns = {}", self.xruns);
        if self.xruns != 0 {
            println!(
                "loopback_first_xrun_capture_frame = {}",
                self.xrun_frame_range.0
            );
            println!(
                "loopback_last_xrun_capture_frame = {}",
                self.xrun_frame_range.1
            );
        }
        println!("loopback_capture_error = {}", self.failed);
        let peak = self
            .frames
            .as_flattened()
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        println!("loopback_capture_peak = {peak}");
        if let Some(reference) = reference {
            report_comparison("loopback", reference, &self.frames, rate, self.complete());
        }
    }

    pub fn compare_streamed(&self, streamed: &Self, rate: u32) {
        report_comparison(
            "loopback_pair",
            &self.frames,
            &streamed.frames,
            rate,
            self.complete() && streamed.complete(),
        );
    }

    fn complete(&self) -> bool {
        !self.failed && self.dropped == 0
    }
}

fn report_comparison(
    label: &str,
    reference: &[StereoFrame],
    captured: &[StereoFrame],
    rate: u32,
    complete: bool,
) {
    let Some(result) = compare(reference, captured, rate as usize) else {
        println!("{label}_continuity = inconclusive");
        return;
    };
    println!("{label}_start_offset_frames = {}", result.start_offset);
    println!("{label}_anchor_correlation = {:.6}", result.anchor_score);
    println!("{label}_matched_windows = {}", result.matched);
    println!("{label}_unmatched_windows = {}", result.unmatched);
    println!("{label}_quiet_windows = {}", result.quiet);
    println!("{label}_shift_events = {}", result.shifts);
    println!("{label}_largest_shift_frames = {}", result.largest_shift);
    if result.matched != 0 {
        println!(
            "{label}_lowest_matched_correlation = {:.6}",
            result.lowest_match
        );
    }
    if let Some(frame) = result.first_issue {
        println!("{label}_first_issue_reference_frame = {frame}");
    }
    let status = if !complete || result.matched == 0 {
        "inconclusive"
    } else if result.shifts != 0 {
        "offset_changes"
    } else if result.unmatched != 0 {
        "unmatched_windows"
    } else {
        "matched"
    };
    println!("{label}_continuity = {status}");
}

#[derive(Debug)]
struct Comparison {
    start_offset: isize,
    anchor_score: f64,
    matched: usize,
    unmatched: usize,
    quiet: usize,
    shifts: usize,
    largest_shift: usize,
    lowest_match: f64,
    first_issue: Option<usize>,
}

fn compare(reference: &[StereoFrame], captured: &[StereoFrame], rate: usize) -> Option<Comparison> {
    // A render start can contain a discontinuity. Try a few later audible
    // windows before giving up, then assess the first window at the same offset.
    let mut anchor = None;
    for (index, window) in reference
        .chunks(WINDOW)
        .enumerate()
        .filter(|(_, window)| is_active(window))
        .take(3)
    {
        let position = (index * WINDOW) as isize;
        if let Some((captured_position, score)) = find_window(window, captured, position, rate) {
            if anchor.is_none_or(|(_, previous)| score > previous) {
                anchor = Some((captured_position as isize - position, score));
            }
            if score >= MATCH_SCORE {
                break;
            }
        }
    }
    let (start_offset, score) = anchor?;
    let mut offset = start_offset;
    let mut result = Comparison {
        start_offset,
        anchor_score: score,
        matched: 0,
        unmatched: 0,
        quiet: 0,
        shifts: 0,
        largest_shift: 0,
        lowest_match: 1.0,
        first_issue: None,
    };
    if score < MATCH_SCORE {
        return Some(result);
    }
    for (index, window) in reference.chunks(WINDOW).enumerate() {
        if !is_active(window) {
            result.quiet += 1;
            continue;
        }
        let source = index * WINDOW;
        let expected = source as isize + offset;
        let reference_energy = energy(window);
        let score = usize::try_from(expected)
            .ok()
            .and_then(|start| captured.get(start..start.saturating_add(window.len())))
            .map_or(0.0, |slice| correlation(window, reference_energy, slice));

        if score >= MATCH_SCORE {
            result.matched += 1;
            result.lowest_match = result.lowest_match.min(score);
            continue;
        }

        result.first_issue.get_or_insert(source);
        match find_window(window, captured, expected, rate / 20) {
            Some((start, score)) if score >= MATCH_SCORE => {
                let new_offset = start as isize - source as isize;
                result.shifts += 1;
                result.largest_shift = result.largest_shift.max(offset.abs_diff(new_offset));
                result.lowest_match = result.lowest_match.min(score);
                offset = new_offset;
                result.matched += 1;
            }
            _ => result.unmatched += 1,
        }
    }
    Some(result)
}

fn find_window(
    reference: &[StereoFrame],
    captured: &[StereoFrame],
    center: isize,
    radius: usize,
) -> Option<(usize, f64)> {
    let last = captured.len().checked_sub(reference.len())?;
    let low = center.saturating_sub(radius as isize).max(0) as usize;
    let high = last.min(usize::try_from(center.saturating_add(radius as isize)).ok()?);
    let reference_energy = energy(reference);
    let mut best = None;
    let mut best_score = 0.0;

    for start in low..=high {
        let score = correlation(
            reference,
            reference_energy,
            &captured[start..start + reference.len()],
        );
        if score > best_score {
            best = Some((start, score));
            best_score = score;
            if score >= 1.0 - 1e-12 {
                break;
            }
        }
    }
    best
}

fn is_active(samples: &[StereoFrame]) -> bool {
    samples.len() >= 32 && energy(samples) > MIN_MEAN_SQUARE * 2.0 * samples.len() as f64
}

fn energy(samples: &[StereoFrame]) -> f64 {
    samples
        .iter()
        .map(|&[left, right]| {
            let (left, right) = (f64::from(left), f64::from(right));
            left * left + right * right
        })
        .sum()
}

fn correlation(reference: &[StereoFrame], reference_energy: f64, candidate: &[StereoFrame]) -> f64 {
    let mut dot = 0.0;
    let mut candidate_energy = 0.0;
    for (&[ref_l, ref_r], &[got_l, got_r]) in reference.iter().zip(candidate) {
        let (got_l, got_r) = (f64::from(got_l), f64::from(got_r));
        dot += f64::from(ref_l) * got_l + f64::from(ref_r) * got_r;
        candidate_energy += got_l * got_l + got_r * got_r;
    }

    if candidate_energy > 0.0 && candidate_energy.is_finite() && dot.is_finite() {
        (dot / (candidate_energy * reference_energy).sqrt()).min(1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::{WINDOW, compare};

    fn signal() -> Vec<[f32; 2]> {
        let mut seed = 41_u32;
        (0..WINDOW * 6)
            .map(|_| {
                let mut next = || {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((seed >> 8) as f32 / (1 << 24) as f32) - 0.5
                };
                [next(), next()]
            })
            .collect()
    }

    #[test]
    fn aligns_leading_silence_and_gain() {
        let reference = signal();
        let mut captured = vec![[0.0; 2]; 79];
        captured.extend(
            reference
                .iter()
                .map(|&[left, right]| [left * 0.08, right * 0.08]),
        );

        let result = compare(&reference, &captured, 48_000).unwrap();
        assert_eq!(result.start_offset, 79);
        assert_eq!(result.matched, 6);
        assert_eq!(result.unmatched, 0);
        assert_eq!(result.shifts, 0);
    }

    #[test]
    fn detects_missing_pcm_and_recovers_alignment() {
        let reference = signal();
        let mut captured = vec![[0.0; 2]; 79];
        captured.extend(&reference[..(3 * WINDOW + 128)]);
        captured.extend(&reference[(3 * WINDOW + 128 + 113)..]);

        let result = compare(&reference, &captured, 48_000).unwrap();
        assert_eq!(result.unmatched, 1);
        assert_eq!(result.first_issue, Some(3 * WINDOW));
        assert_eq!(result.shifts, 1);
        assert_eq!(result.largest_shift, 113);
    }

    #[test]
    fn compares_two_captures_after_the_same_mixer_processing() {
        let reference = signal();
        let mixed: Vec<_> = reference
            .iter()
            .map(|&[left, right]| [left * 0.6 + right * 0.4, right * 0.6 + left * 0.4])
            .collect();
        let mut streamed = vec![[0.0; 2]; 90];
        streamed.extend_from_slice(&mixed);
        let mut ram = vec![[0.0; 2]; 70];
        ram.extend_from_slice(&mixed);

        let direct = compare(&reference, &streamed, 48_000).unwrap();
        assert_eq!(direct.matched, 0);
        let pair = compare(&ram, &streamed, 48_000).unwrap();
        assert_eq!(pair.matched, 7);
        assert_eq!(pair.unmatched, 0);
        assert_eq!(pair.shifts, 0);
        assert_eq!(pair.start_offset, 20);
    }

    #[test]
    fn checks_the_start_even_if_a_later_window_is_used_for_alignment() {
        let reference = signal();
        let mut captured = reference.clone();
        captured[..WINDOW].fill([0.0; 2]);

        let result = compare(&reference, &captured, 48_000).unwrap();
        assert_eq!(result.start_offset, 0);
        assert_eq!(result.matched, 5);
        assert_eq!(result.unmatched, 1);
        assert_eq!(result.first_issue, Some(0));
    }
}
