use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::PathBuf,
};

use super::*;
use vasilka_engine::{
    transport::transport,
    worker::{Request, Worker},
};

#[derive(Args)]
pub struct SessionArgs {
    file: PathBuf,
    #[arg(long)]
    reopen: bool,
    /// Inject an endpoint loss in the first epoch, then test automatic recovery.
    #[arg(long)]
    inject_device_loss: bool,
    #[arg(long)]
    alternate: Option<PathBuf>,
    #[arg(long, default_value_t = 15)]
    seconds: u64,
    #[arg(long, default_value_t = 0)]
    start_frame: u64,
    #[arg(long)]
    end_frame: Option<u64>,
    #[arg(long, default_value_t = 0)]
    switches: usize,
    /// Repeat the same cursor to measure a warm or uncached one-shot path.
    #[arg(long)]
    fixed_start: bool,
    /// Let each finite audition finish before starting the next one.
    #[arg(long, conflicts_with = "loopback")]
    idle_between: bool,
    #[arg(long, default_value_t = -45.0, allow_negative_numbers = true)]
    gain_db: f32,
    #[arg(long)]
    mute: bool,
    #[arg(long)]
    loopback: bool,
    /// Capture only this process in addition to the selected endpoint mix.
    #[arg(long, requires = "loopback")]
    process_loopback: bool,
    #[arg(long)]
    loopback_buffer_frames: Option<NonZeroU32>,
    #[arg(long)]
    load: bool,
    #[arg(long)]
    no_cache: bool,
}

pub fn run(args: SessionArgs) -> Result<(), Box<dyn Error>> {
    let mut epoch = 1;
    let mut recoveries = 0;
    loop {
        match run_epoch(&args, epoch) {
            Ok(()) if args.reopen && epoch == 1 => {}
            Ok(()) => return Ok(()),
            Err(error)
                if recoveries < 2
                    && error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|error| error.kind() == io::ErrorKind::NotConnected) =>
            {
                eprintln!("device lost in epoch {epoch}; reopening output: {error}");
                recoveries += 1;
                thread::sleep(Duration::from_millis(250));
            }
            Err(error) => return Err(error),
        }
        epoch += 1;
    }
}

fn run_epoch(args: &SessionArgs, epoch: u64) -> Result<(), Box<dyn Error>> {
    #[cfg(not(windows))]
    if args.process_loopback {
        return Err(io::Error::other("process loopback needs Windows").into());
    }
    if args.seconds == 0 || !(-60.0..=0.0).contains(&args.gain_db) {
        return Err(io::Error::other("invalid duration or gain").into());
    }
    if args.loopback && (args.mute || args.switches != 0) {
        return Err(io::Error::other("cycle comparison requires audible, steady playback").into());
    }
    let host = cpal::default_host();
    let default = host
        .default_output_device()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no output device"))?;
    let device = host
        .device_by_id(&default.id()?)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "output device disappeared"))?;
    let selected = select_config(&device, 48_000)?;
    let config = selected.config();
    let rate = NonZeroU32::new(config.sample_rate)
        .ok_or_else(|| io::Error::other("device reports zero rate"))?;
    let media = PcmSource::open(&args.file)?.info();
    let end = args
        .end_frame
        .or(media.frames)
        .ok_or_else(|| io::Error::other("explicit loop end is required"))?;
    if end <= args.start_frame {
        return Err(io::Error::other("empty session loop").into());
    }
    let cycle_frames =
        ((end - args.start_frame) as u128 * rate.get() as u128).div_ceil(media.sample_rate as u128);
    if args.loopback {
        if !host.id().name().eq_ignore_ascii_case("wasapi")
            || cycle_frames > RAM_COMPARE_FRAMES as u128
        {
            return Err(io::Error::other(
                "loopback needs WASAPI and a loop within the diagnostic PCM budget",
            )
            .into());
        }
        if let Some(path) = &args.alternate {
            let alternate = PcmSource::open(path)?.info();
            if alternate.sample_rate != media.sample_rate
                || alternate.frames.is_none_or(|frames| frames < end)
            {
                return Err(io::Error::other(
                    "the alternate must have the same rate and cover the loop region",
                )
                .into());
            }
        }
    }

    let period = rate.get() as usize / 100;
    let (control, feeds, output, mut spans) = transport(rate.get(), epoch, period, 512);
    control.gain(if args.mute {
        0.0
    } else {
        10.0_f32.powf(args.gain_db / 20.0)
    });
    let mut worker = Worker::spawn(control.clone(), feeds, rate, period)?;
    let (reports, mut monitor) = RingBuffer::new(512);
    let failures = Arc::new(AtomicBool::new(false));
    let lost = Arc::new(AtomicUsize::new(0));
    let xruns = Arc::new(AtomicUsize::new(0));
    let stream = open_output(
        &device,
        config,
        selected.sample_format(),
        Callback {
            reports,
            lost_reports: Arc::clone(&lost),
            output: NativeRenderer::Session(output),
            scratch: [[0.0; 2]; BLOCK_FRAMES],
            channels: config.channels as usize,
            gain: 1.0,
            previous_callback: None,
        },
        Arc::clone(&failures),
        Arc::clone(&xruns),
    )?;
    let mut capture = args
        .loopback
        .then(|| {
            Capture::start_buffered(
                &device,
                config,
                selected.sample_format(),
                0,
                args.loopback_buffer_frames
                    .map_or(BufferSize::Default, |frames| {
                        BufferSize::Fixed(frames.get())
                    }),
            )
        })
        .transpose()?;
    let mut waveform = capture
        .as_ref()
        .map(|_| CycleCheck::new(cycle_frames as usize, rate.get()));
    #[cfg(windows)]
    let mut isolated = args
        .process_loopback
        .then(|| super::process_capture::ProcessCapture::start(rate.get()))
        .transpose()?;
    #[cfg(windows)]
    let mut isolate_waveform = isolated
        .as_ref()
        .map(|_| CycleCheck::new(cycle_frames as usize, rate.get()));
    let _load = args.load.then(|| Load::start(args.file.clone()));
    let mut request = Request {
        file: args.file.clone(),
        start: args.start_frame,
        end: Some(end),
        repeat_from: (!args.idle_between).then_some(args.start_frame),
        smooth_start: false,
        cache: !args.no_cache,
        skip_silence: false,
        semitones: 0,
            envelopes:None,
    };
    stream.play()?;
    let began = Instant::now();
    let mut submitted = began;
    let mut pending = worker.play(request.clone());
    let mut previous = pending;
    let mut last_seen = began;
    let mut last_stats = RenderStats::default();
    let mut removed_xruns = 0;
    let mut switched_alternate = false;
    let mut alternate_pending = false;
    let mut exercises = 0;
    let mut onsets = Vec::new();
    let mut callback_us = vec![0_u64; 10_001];
    let mut late = 0_u64;
    let mut over_quarter = 0_u64;
    let mut next_log = Duration::from_secs(60);

    loop {
        let inject =
            args.inject_device_loss && epoch == 1 && began.elapsed() >= Duration::from_millis(250);
        if inject || failures.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "output stream was invalidated",
            )
            .into());
        }
        if let Some((generation, error)) = worker.error() {
            return Err(io::Error::other(format!("generation {generation}: {error}")).into());
        }
        while let Ok(report) = monitor.pop() {
            last_seen = report.started;
            last_stats = report.stats;
            callback_us[report.elapsed.as_micros().min(10_000) as usize] += 1;
            let period = frame_duration(report.frames, rate.get());
            if report.elapsed > period {
                late += 1;
            }
            if report.elapsed > period / 4 {
                over_quarter += 1;
            }
            let first = report.stats.device_frames - report.frames as u64;
            while spans
                .peek()
                .is_ok_and(|span| span.device_frame < report.stats.device_frames)
            {
                let Ok(span) = spans.pop() else { break };
                if span.generation == pending {
                    let lead = report.buffer_lead.saturating_add(frame_duration(
                        span.device_frame.saturating_sub(first) as usize,
                        rate.get(),
                    ));
                    onsets.push(
                        report
                            .started
                            .checked_add(lead)
                            .unwrap_or(report.started)
                            .saturating_duration_since(submitted),
                    );
                    pending = 0;
                }
            }
        }
        if last_seen.elapsed() > Duration::from_secs(3) {
            return Err(io::Error::other("device stopped calling the renderer").into());
        }
        if let (Some(capture), Some(waveform)) = (capture.as_mut(), waveform.as_mut()) {
            if alternate_pending && pending == 0 {
                waveform.restart();
                #[cfg(windows)]
                if let Some(check) = isolate_waveform.as_mut() {
                    check.restart();
                }
                alternate_pending = false;
            }
            capture.drain(|pcm| waveform.accept(pcm));
            let (drops, capture_xruns, error) = capture.counters();
            if error || drops != 0 {
                return Err(io::Error::other(format!(
                    "loopback failed: dropped={drops}, capture_xruns={capture_xruns}"
                ))
                .into());
            }
            removed_xruns = capture_xruns;
        }

        #[cfg(windows)]
        if let (Some(isolated), Some(check)) = (isolated.as_mut(), isolate_waveform.as_mut()) {
            isolated.drain(|pcm| check.accept(pcm));
            let (drops, capture_xruns, error) = isolated.counters();
            if error || drops != 0 {
                return Err(io::Error::other(format!(
                    "process loopback failed: dropped={drops}, capture_xruns={capture_xruns}"
                ))
                .into());
            }
        }
        let elapsed = began.elapsed();
        if args.switches == 0
            && !switched_alternate
            && elapsed >= Duration::from_secs(args.seconds) / 2
            && let Some(file) = &args.alternate
        {
            request.file.clone_from(file);
            request.smooth_start = true;
            submitted = Instant::now();
            pending = worker.play(request.clone());
            alternate_pending = true;
            switched_alternate = true;
        }

        if pending == 0
            && exercises < args.switches
            && (!args.idle_between || control.completed() == previous)
        {
            exercises += 1;
            if let Some(file) = &args.alternate {
                request.file = if exercises % 2 == 0 {
                    args.file.clone()
                } else {
                    file.clone()
                };
            }
            if !args.fixed_start {
                request.start =
                    args.start_frame + (exercises as u64 * 32 % (end - args.start_frame));
            }
            request.smooth_start = true;
            submitted = Instant::now();
            pending = worker.play(request.clone());
            previous = pending;
        }
        if elapsed >= Duration::from_secs(args.seconds)
            && exercises == args.switches
            && pending == 0
        {
            break;
        }
        if pending != 0 && submitted.elapsed() > Duration::from_secs(4) {
            return Err(io::Error::other(format!(
                "generation {pending} did not reach device output"
            ))
            .into());
        }
        if elapsed >= next_log {
            println!(
                "elapsed_s={} audio_frames={} underrun_frames={} late_callbacks={} loopback_xruns={} loopback_mismatches={}",
                elapsed.as_secs(),
                last_stats.audio_frames,
                last_stats.underrun_frames,
                late,
                removed_xruns,
                waveform.as_ref().map_or(0, |check| check.bad)
            );
            #[cfg(windows)]
            if let (Some(isolated), Some(check)) = (isolated.as_ref(), isolate_waveform.as_ref()) {
                println!(
                    "process_loopback_xruns={} process_loopback_mismatches={} process_loopback_shifts={}",
                    isolated.counters().1,
                    check.bad,
                    check.shifts
                );
            }
            next_log += Duration::from_secs(60);
        }
        thread::sleep(Duration::from_millis(1));
    }

    worker.stop();
    thread::sleep(Duration::from_millis(45));
    drop(stream);
    println!("session_device = {}", device.description()?.name());
    println!("session_epoch = {epoch}");
    println!("session_rate_hz = {rate}");
    println!("session_elapsed_ms = {}", began.elapsed().as_millis());
    println!("session_started_generations = {}", onsets.len());
    println!("session_switches = {exercises}");
    onsets.sort_unstable();
    println!(
        "session_predicted_onset_p95_us = {}",
        onsets
            .get((onsets.len() * 95).div_ceil(100).saturating_sub(1))
            .map_or(0, Duration::as_micros)
    );
    println!("session_late_callbacks = {late}");
    println!("session_callbacks_over_quarter_period = {over_quarter}");
    println!("session_callback_p99_us = {}", percentile(&callback_us, 99));
    println!(
        "session_lost_callback_reports = {}",
        lost.load(Ordering::Relaxed)
    );
    if host.id().name().eq_ignore_ascii_case("wasapi") {
        println!("session_output_xruns = unavailable");
    } else {
        println!(
            "session_output_xrun_errors = {}",
            xruns.load(Ordering::Relaxed)
        );
    }
    println!("session_capture_xruns = {removed_xruns}");
    #[cfg(windows)]
    if let (Some(isolated), Some(check)) = (isolated.as_ref(), isolate_waveform.as_ref()) {
        println!("session_process_loopback_matches = {}", check.good);
        println!("session_process_loopback_mismatches = {}", check.bad);
        println!("session_process_loopback_shifts = {}", check.shifts);
        println!("session_process_loopback_xruns = {}", isolated.counters().1);
        if check.bad != 0 || check.shifts != 0 || check.good == 0 || isolated.counters().1 != 0 {
            return Err(io::Error::other(
                "the process loopback waveform did not pass the cycle comparison",
            )
            .into());
        }
        println!("session_process_loopback_result = passed");
    }
    if let Some(check) = waveform {
        println!("session_loopback_matched = {}", check.good);
        println!("session_loopback_mismatches = {}", check.bad);
        println!("session_loopback_quiet = {}", check.quiet);
        println!("session_loopback_shifts = {}", check.shifts);
        if let Some(first) = check.first_shift {
            println!("session_loopback_first_shift_frames = {first}");
        }
        match assess_mix(&check, removed_xruns, args.process_loopback) {
            MixResult::Matched => println!("session_endpoint_mix_result = matched"),
            MixResult::Inconclusive => println!("session_endpoint_mix_result = inconclusive"),
            MixResult::Failed => {
                print_stats(last_stats);
                return Err(io::Error::other(
                    "the endpoint loopback did not pass the cycle comparison",
                )
                .into());
            }
        }
    }
    print_stats(last_stats);
    println!("buffering_frames = {}", last_stats.buffering_frames);
    if last_stats.underrun_frames != 0 || late != 0 {
        return Err(io::Error::other("session timing acceptance failed").into());
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum MixResult {
    Matched,
    Inconclusive,
    Failed,
}

fn assess_mix(check: &CycleCheck, xruns: usize, process_verified: bool) -> MixResult {
    if check.good == 0 || check.shifts != 0 || xruns != 0 {
        MixResult::Failed
    } else if check.bad == 0 {
        MixResult::Matched
    } else if process_verified {
        // The endpoint also contains other Windows streams. Its unmatched
        // samples cannot be attributed to this process after its capture passed.
        MixResult::Inconclusive
    } else {
        MixResult::Failed
    }
}

fn percentile(histogram: &[u64], pct: u64) -> usize {
    let count = histogram.iter().sum::<u64>();
    let threshold = (count * pct).div_ceil(100);
    let mut seen = 0;
    histogram
        .iter()
        .position(|&n| {
            seen += n;
            seen >= threshold
        })
        .unwrap_or(0)
}

struct CycleCheck {
    reference: Vec<StereoFrame>,
    cycle: usize,
    skip: usize,
    settle: usize,
    position: usize,
    frames: usize,
    dot: f64,
    expected: f64,
    data: [[f32; 2]; 1024],
    shifts: u64,
    offset: isize,
    first_shift: Option<isize>,
    actual: f64,
    good: u64,
    bad: u64,
    quiet: u64,
}

impl CycleCheck {
    fn new(cycle: usize, rate: u32) -> Self {
        Self {
            reference: Vec::with_capacity(cycle),
            cycle,
            skip: rate as usize * 2,
            settle: rate as usize * 2,
            position: 0,
            frames: 0,
            dot: 0.0,
            expected: 0.0,
            data: [[0.0; 2]; 1024],
            shifts: 0,
            offset: 0,
            first_shift: None,
            actual: 0.0,
            good: 0,
            bad: 0,
            quiet: 0,
        }
    }

    fn restart(&mut self) {
        self.reference.clear();
        self.skip = self.settle;
        self.position = 0;
        self.offset = 0;
        self.reset_window();
    }

    fn reset_window(&mut self) {
        self.frames = 0;
        self.dot = 0.0;
        self.expected = 0.0;
        self.actual = 0.0;
    }

    fn accept(&mut self, data: &[StereoFrame]) {
        let skip = data.len().min(self.skip);
        self.skip -= skip;
        for frame in &data[skip..] {
            if self.reference.len() < self.cycle {
                self.reference.push(*frame);
                continue;
            }
            self.data[self.frames] = *frame;
            let index =
                (self.position as isize + self.offset).rem_euclid(self.cycle as isize) as usize;
            for (reference, actual) in self.reference[index].iter().zip(frame) {
                let (reference, actual) = (f64::from(*reference), f64::from(*actual));
                self.dot += reference * actual;
                self.expected += reference * reference;
                self.actual += actual * actual;
            }
            self.position += 1;
            self.frames += 1;
            if self.position == self.cycle {
                self.position = 0;
            }
            if self.frames == 1024 {
                if self.expected.max(self.actual) < 1e-8 * 2.0 * 1024.0 {
                    self.quiet += 1;
                } else if self.dot / (self.expected * self.actual).sqrt() >= 0.999 {
                    self.good += 1;
                } else {
                    self.realign();
                }
                self.reset_window();
            }
        }
    }
    fn realign(&mut self) {
        let start = self.position as isize - self.frames as isize + self.offset;
        let mut candidate = (0, 0.0);
        // Keep the search off the audio callback and cap it per 1024-frame window.
        for shift in (-512_isize..=512).step_by(4).chain(-3..=3) {
            let score = self.score(start + shift, 8);
            if score > candidate.1 {
                candidate = (shift, score);
            }
        }
        let mut best = (0, 0.0);
        for shift in candidate.0 - 4..=candidate.0 + 4 {
            let score = self.score(start + shift, 1);
            if score > best.1 && shift != 0 {
                best = (shift, score);
            }
        }
        if best.1 >= 0.999 {
            self.offset += best.0;
            self.shifts += 1;
            self.first_shift.get_or_insert(best.0);
        } else {
            self.bad += 1;
        }
    }

    fn score(&self, start: isize, stride: usize) -> f64 {
        let mut dot = 0.0;
        let mut expected = 0.0;
        let mut actual = 0.0;
        let mut position = start.rem_euclid(self.cycle as isize) as usize;
        for got in self.data.iter().step_by(stride) {
            for (&reference, &sample) in self.reference[position].iter().zip(got) {
                let (reference, sample) = (f64::from(reference), f64::from(sample));
                dot += reference * sample;
                expected += reference * reference;
                actual += sample * sample;
            }
            position += stride;
            if position >= self.cycle {
                position %= self.cycle;
            }
        }
        dot / (expected * actual).sqrt()
    }
}

struct Load {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Load {
    fn start(file: PathBuf) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            let Ok(file) = File::open(file) else { return };
            let mut reader = BufReader::new(file);
            let mut buffer = vec![0_u8; 64 * 1024];
            let mut digest = 0_u64;
            while !flag.load(Ordering::Relaxed) {
                match reader.read(&mut buffer) {
                    Ok(0) => {
                        if reader.seek(SeekFrom::Start(0)).is_err() {
                            break;
                        }
                    }
                    Ok(bytes) => {
                        for value in &buffer[..bytes] {
                            digest = digest.rotate_left(7).wrapping_mul(3) ^ u64::from(*value);
                        }
                        std::hint::black_box(digest);
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CycleCheck, MixResult, assess_mix};

    #[test]
    fn distinguishes_unattributed_mix_mismatches_from_timing_errors() {
        let mut check = CycleCheck::new(1024, 48_000);
        check.good = 12;
        assert_eq!(assess_mix(&check, 0, false), MixResult::Matched);

        check.bad = 1;
        assert_eq!(assess_mix(&check, 0, false), MixResult::Failed);
        assert_eq!(assess_mix(&check, 0, true), MixResult::Inconclusive);
        assert_eq!(assess_mix(&check, 1, true), MixResult::Failed);

        check.shifts = 1;
        assert_eq!(assess_mix(&check, 0, true), MixResult::Failed);
    }
}
