#[cfg(windows)]
mod process_capture;
pub(crate) mod record;
pub(crate) mod session;

use std::{
    error::Error,
    io,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use clap::Args;
use cpal::{
    BufferSize, Device, DeviceId, ErrorKind, FromSample, SampleFormat, SizedSample, Stream,
    StreamConfig, StreamInstant, SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Producer, RingBuffer};
use vasilka_core::StereoFrame;
use vasilka_engine::{BLOCK_FRAMES, Output, RenderStats, audition};
use vasilka_media::PcmSource;

use crate::{
    AudioArgs,
    loopback::{Capture, Recording},
    playback::{Mode, Playback, RAM_COMPARE_FRAMES, output_frame_count, print_stats},
    print_media,
};

#[derive(Args)]
pub struct DeviceArgs {
    /// Output device ID listed by audio-check. Defaults to the system device.
    #[arg(long)]
    device: Option<DeviceId>,
    /// Requested output rate. Falls back to the device default if unsupported.
    #[arg(long, default_value_t = NonZeroU32::new(48000).unwrap())]
    rate: NonZeroU32,
    /// Request a fixed buffer in frames. Otherwise use the host default.
    #[arg(long)]
    buffer_frames: Option<NonZeroU32>,
    /// Output gain in dB, from -60 to 0.
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    gain_db: f32,
    /// Exercise the native callback and PCM feed while sending silence.
    #[arg(long)]
    mute: bool,
    /// Measure the shared WASAPI render endpoint against the prepared PCM.
    #[arg(long)]
    loopback: bool,
    /// Device-frame index of a test signal onset in an otherwise quiet recording.
    #[arg(long, requires = "loopback", conflicts_with_all = ["mute", "compare_modes"])]
    playhead_marker_frame: Option<u64>,
    /// Play once from disk and once from RAM, comparing the WASAPI captures in memory.
    #[arg(long, conflicts_with = "mode")]
    compare_modes: bool,
}

pub fn audio_check() -> Result<(), Box<dyn Error>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = sender.send(list_devices());
    });
    let text = receiver.recv_timeout(Duration::from_secs(8))??;
    println!("{text}");
    Ok(())
}

fn list_devices() -> Result<String, cpal::Error> {
    use std::fmt::Write as _;
    let host = cpal::default_host();
    let default_output = host
        .default_output_device()
        .and_then(|device| device.id().ok());
    let mut report = format!(
        "host = {}
",
        host.id().name()
    );
    for (direction, devices) in [
        ("output", host.output_devices()?),
        ("input", host.input_devices()?),
    ] {
        for device in devices {
            let config = match direction {
                "output" => device.default_output_config(),
                _ => device.default_input_config(),
            };
            let id = device.id()?;
            let default = direction == "output" && default_output.as_ref() == Some(&id);
            let name = device.description();
            let name = name.as_ref().map_or("(unknown device)", |desc| desc.name());
            let _ = writeln!(
                report,
                "{direction} name={name:?} id={id} default={default} format={config:?}"
            );
        }
    }
    Ok(report)
}

pub fn play(audio: &AudioArgs, args: DeviceArgs) -> Result<(), Box<dyn Error>> {
    if !(-60.0..=0.0).contains(&args.gain_db) {
        return Err(io::Error::other("gain in dB must be between -60 and 0").into());
    }
    let host = cpal::default_host();
    let device = if let Some(id) = args.device.as_ref() {
        host.device_by_id(id)
    } else {
        host.default_output_device()
    }
    .ok_or_else(|| io::Error::other("no matching output device"))?;
    // Bind both measurements to the endpoint selected at the start of the command.
    let device = if args.compare_modes {
        host.device_by_id(&device.id()?)
            .ok_or_else(|| io::Error::other("could not resolve a stable output device ID"))?
    } else {
        device
    };
    let selected = select_config(&device, args.rate.get())?;
    let mut config = selected.config();
    if let Some(frames) = args.buffer_frames {
        config.buffer_size = BufferSize::Fixed(frames.get());
    }
    let rate = NonZeroU32::new(config.sample_rate)
        .ok_or_else(|| io::Error::other("device reports a zero sample rate"))?;

    let output_device = OutputDevice {
        device,
        config,
        format: selected.sample_format(),
        host: host.id().name(),
        rate,
    };
    if args.compare_modes {
        let streamed = play_once(audio, &args, &output_device, Mode::Stream)?;
        let ram = play_once(audio, &args, &output_device, Mode::Ram)?;
        if let (false, Some(streamed), Some(ram)) = (args.mute, streamed, ram) {
            ram.compare_streamed(&streamed, rate.get());
        }
    } else {
        play_once(audio, &args, &output_device, audio.mode)?;
    }
    Ok(())
}

struct OutputDevice {
    device: Device,
    config: StreamConfig,
    format: SampleFormat,
    host: &'static str,
    rate: NonZeroU32,
}

fn play_once(
    audio: &AudioArgs,
    args: &DeviceArgs,
    output_device: &OutputDevice,
    mode: Mode,
) -> Result<Option<Recording>, Box<dyn Error>> {
    let OutputDevice {
        ref device,
        config,
        format,
        host,
        rate,
    } = *output_device;
    let source = PcmSource::open(&audio.file)?;
    let media = source.info();
    let loopback_frames = if args.loopback || args.compare_modes {
        if !host.eq_ignore_ascii_case("wasapi") {
            return Err(io::Error::other("loopback diagnostics require WASAPI").into());
        }
        let frames = output_frame_count(media, audio.start_frame, audio.end_frame, rate)
            .filter(|&frames| frames <= RAM_COMPARE_FRAMES as u128)
            .ok_or_else(|| {
                io::Error::other("loopback needs a known range within the 32 MiB PCM limit")
            })?;
        Some(frames as usize)
    } else {
        None
    };
    let preparation_started = Instant::now();
    let mut playback = Playback::new(source, audio.start_frame, audio.end_frame, rate, mode)?;
    let feed_blocks = ((rate.get() as u64 / 4).div_ceil(BLOCK_FRAMES as u64) as usize).max(4);
    let (mut feed, output, mut spans) = audition(feed_blocks, 128, 1, 1);
    playback.fill(&mut feed)?;
    let ready_frames = playback.fed_frames();
    let preparation_time = preparation_started.elapsed();

    let (reports, mut monitor) = RingBuffer::new(256);
    let failures = Arc::new(AtomicBool::new(false));
    let lost_reports = Arc::new(AtomicUsize::new(0));
    let backend_xruns = Arc::new(AtomicUsize::new(0));
    let gain = if args.mute {
        0.0
    } else {
        10.0_f32.powf(args.gain_db / 20.0)
    };
    let render = Callback {
        reports,
        lost_reports: Arc::clone(&lost_reports),
        output: NativeRenderer::Audition(output),
        scratch: [[0.0; 2]; BLOCK_FRAMES],
        channels: config.channels as usize,
        gain,
        previous_callback: None,
    };
    let stream = open_output(
        device,
        config,
        format,
        render,
        Arc::clone(&failures),
        Arc::clone(&backend_xruns),
    )?;
    let mut capture = loopback_frames
        .map(|frames| {
            if args.playhead_marker_frame.is_some() {
                Capture::start_timestamped(device, config, format, frames)
            } else {
                Capture::start(device, config, format, frames)
            }
        })
        .transpose()?;
    if capture.is_some() {
        thread::sleep(Duration::from_millis(75));
    }

    let started = Instant::now();
    stream.play()?;
    let mut diagnostics = Diagnostics {
        marker_frame: args.playhead_marker_frame,
        ..Diagnostics::default()
    };
    let mut last_callback = started;

    let stats = loop {
        if failures.load(Ordering::Acquire) {
            return Err(io::Error::other("audio device or stream failed during playback").into());
        }

        playback.fill(&mut feed)?;
        if let Some(capture) = capture.as_mut() {
            capture.collect();
        }
        while spans.pop().is_ok() {}
        if let Some(last) = diagnostics.collect(rate.get(), &mut monitor) {
            last_callback = last.started;
            if last.ended {
                let drain = last
                    .buffer_lead
                    .saturating_add(frame_duration(last.frames, rate.get()));
                if drain <= Duration::from_secs(2) {
                    thread::sleep(drain.saturating_sub(last.started.elapsed()));
                }
                break last.stats;
            }
        }
        if last_callback.elapsed() > Duration::from_secs(3) {
            return Err(io::Error::other("audio device stopped delivering callbacks").into());
        }
        thread::sleep(Duration::from_millis(1));
    };
    drop(stream);
    if failures.load(Ordering::Acquire) {
        return Err(io::Error::other("audio device or stream failed while draining").into());
    }

    print_media(media);
    println!("backend = {host}");
    if let Ok(description) = device.description() {
        println!("output_device = {}", description.name());
    }
    println!("mode = {mode:?}");
    println!("muted = {}", args.mute);
    println!("requested_rate_hz = {}", args.rate);
    println!("output_rate_hz = {rate}");
    println!("output_channels = {}", config.channels);
    println!("output_format = {format}");
    println!("requested_buffer = {:?}", config.buffer_size);
    println!("preroll_pcm_frames = {ready_frames}");
    println!(
        "prepare_ms = {:.3}",
        preparation_time.as_secs_f64() * 1000.0
    );
    print_stats(stats);
    if host.eq_ignore_ascii_case("wasapi") {
        println!("backend_xruns = unavailable");
    } else {
        println!(
            "backend_xrun_errors = {}",
            backend_xruns.load(Ordering::Relaxed)
        );
    }
    diagnostics.print(lost_reports.load(Ordering::Relaxed));
    let recording = capture.map(Capture::finish);
    if let Some(recording) = recording.as_ref() {
        if args.playhead_marker_frame.is_some() {
            let (Some(predicted), Some(captured)) = (diagnostics.marker_ns, recording.signal_ns)
            else {
                return Err(io::Error::other(
                    "could not identify the scheduled or captured marker",
                )
                .into());
            };
            let error_us = (captured as i128 - predicted as i128) / 1000;
            let budget_us = frame_duration(diagnostics.min_frames.unwrap_or(0), rate.get())
                .as_micros()
                + 16_667;
            println!("playhead_marker_error_us = {error_us}");
            println!("playhead_marker_budget_us = {budget_us}");
            if error_us.unsigned_abs() > budget_us || stats.underrun_frames != 0 {
                return Err(io::Error::other(
                    "playhead marker was outside the measured timing budget",
                )
                .into());
            }
        }
        if args.mute || !args.loopback {
            recording.report(None, rate.get());
        } else {
            // Read a fresh reference only after the streamed run has finished.
            let mut reference;
            let pcm = if let Some(pcm) = playback.prepared_pcm_mut() {
                pcm
            } else {
                reference = Playback::new(
                    PcmSource::open(&audio.file)?,
                    audio.start_frame,
                    audio.end_frame,
                    rate,
                    Mode::Ram,
                )?;
                reference
                    .prepared_pcm_mut()
                    .ok_or_else(|| io::Error::other("loopback reference PCM is unavailable"))?
            };
            for frame in pcm.iter_mut() {
                *frame = frame.map(|sample| convert(sample * gain));
            }
            recording.report(Some(pcm), rate.get());
        }
    }
    Ok(recording)
}

fn select_config(device: &Device, rate: u32) -> Result<SupportedStreamConfig, Box<dyn Error>> {
    let default = device.default_output_config()?;
    if !(1..=2).contains(&default.channels()) {
        return Err(io::Error::other("the default format must have one or two channels").into());
    }
    if default.sample_rate() == rate {
        return Ok(default);
    }

    let matching = device
        .supported_output_configs()
        .ok()
        .and_then(|mut configs| {
            configs.find_map(|config| {
                (config.channels() == default.channels()
                    && config.sample_format() == default.sample_format())
                .then(|| config.try_with_sample_rate(rate))
                .flatten()
            })
        });
    Ok(matching.unwrap_or(default))
}

enum NativeRenderer {
    Audition(Output),
    Session(vasilka_engine::transport::Renderer),
}

impl NativeRenderer {
    fn render(&mut self, pcm: &mut [StereoFrame]) {
        match self {
            Self::Audition(output) => output.render(pcm),
            Self::Session(output) => output.render(pcm),
        }
    }

    fn stats(&self) -> RenderStats {
        match self {
            Self::Audition(output) => output.stats(),
            Self::Session(output) => output.stats(),
        }
    }

    fn ended(&self) -> bool {
        matches!(self, Self::Audition(output) if output.ended())
    }
}

struct Callback {
    reports: Producer<CallbackReport>,
    lost_reports: Arc<AtomicUsize>,
    output: NativeRenderer,
    scratch: [StereoFrame; BLOCK_FRAMES],
    channels: usize,
    gain: f32,
    previous_callback: Option<StreamInstant>,
}

#[derive(Clone, Copy)]
struct CallbackReport {
    started: Instant,
    frames: usize,
    elapsed: Duration,
    gap: Duration,
    buffer_lead: Duration,
    playback_ns: u128,
    ended: bool,
    stats: RenderStats,
}

impl Callback {
    fn render<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T]) {
        let mut blocks = data.chunks_exact_mut(BLOCK_FRAMES * self.channels);
        for block in blocks.by_ref() {
            self.render_block(block);
        }
        self.render_block(blocks.into_remainder());
    }

    fn render_block<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T]) {
        let frame_count = data.len() / self.channels;
        let scratch = &mut self.scratch[..frame_count];
        self.output.render(scratch);
        let mut channels = data.chunks_exact_mut(self.channels);
        for (frame, samples) in scratch.iter().zip(channels.by_ref()) {
            if let [mono] = samples {
                let mixed = (frame[0] * 0.5 + frame[1] * 0.5) * self.gain;
                *mono = convert(mixed);
            } else {
                samples[0] = convert(frame[0] * self.gain);
                samples[1] = convert(frame[1] * self.gain);
            }
        }
        channels.into_remainder().fill(T::EQUILIBRIUM);
    }
}

fn convert<T: SizedSample + FromSample<f32>>(sample: f32) -> T {
    // Integer conversion needs a half-open range so +1 does not overflow.
    let safe = sample.clamp(-1.0, 1.0 - f32::EPSILON / 2.0);
    T::from_sample(safe)
}

fn open_output(
    device: &Device,
    config: StreamConfig,
    format: SampleFormat,
    callback: Callback,
    failures: Arc<AtomicBool>,
    xruns: Arc<AtomicUsize>,
) -> Result<Stream, Box<dyn Error>> {
    let error = move |error: cpal::Error| match error.kind() {
        ErrorKind::Xrun => {
            xruns.fetch_add(1, Ordering::Relaxed);
        }
        ErrorKind::RealtimeDenied => {}
        _ => failures.store(true, Ordering::Release),
    };

    let stream = match format {
        SampleFormat::F32 => typed_output::<f32>(device, config, callback, error),
        SampleFormat::F64 => typed_output::<f64>(device, config, callback, error),
        SampleFormat::I16 => typed_output::<i16>(device, config, callback, error),
        SampleFormat::I24 => typed_output::<cpal::I24>(device, config, callback, error),
        SampleFormat::I32 => typed_output::<i32>(device, config, callback, error),
        SampleFormat::U16 => typed_output::<u16>(device, config, callback, error),
        _ => {
            return Err(
                io::Error::other(format!("unsupported device sample format {format}")).into(),
            );
        }
    }?;
    Ok(stream)
}

fn typed_output<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    mut cb: Callback,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<Stream, cpal::Error> {
    device.build_output_stream(
        config,
        move |data: &mut [T], info| {
            let started = Instant::now();
            let time = info.timestamp();
            let gap = cb
                .previous_callback
                .replace(time.callback)
                .map_or(Duration::ZERO, |previous| {
                    time.callback.duration_since(previous)
                });
            cb.render(data);
            let report = CallbackReport {
                started,
                frames: data.len() / cb.channels,
                elapsed: started.elapsed(),
                gap,
                buffer_lead: time.playback.duration_since(time.callback),
                playback_ns: time.playback.as_nanos(),
                ended: cb.output.ended(),
                stats: cb.output.stats(),
            };
            if cb.reports.push(report).is_err() {
                cb.lost_reports.fetch_add(1, Ordering::Relaxed);
            }
        },
        on_error,
        None,
    )
}

fn frame_duration(frames: usize, rate: u32) -> Duration {
    Duration::from_secs_f64(frames as f64 / rate as f64)
}

#[derive(Default)]
struct Diagnostics {
    callbacks: u64,
    min_frames: Option<usize>,
    max_frames: usize,
    max_runtime: Duration,
    max_gap: Duration,
    max_lead: Duration,
    render_over_period: u64,
    marker_frame: Option<u64>,
    marker_ns: Option<u128>,
}

impl Diagnostics {
    fn collect(
        &mut self,
        rate: u32,
        reports: &mut rtrb::Consumer<CallbackReport>,
    ) -> Option<CallbackReport> {
        let mut latest = None;
        while let Ok(report) = reports.pop() {
            self.callbacks += 1;
            let end = report.stats.device_frames;
            let start = end - report.frames as u64;
            if let Some(frame) = self
                .marker_frame
                .filter(|&frame| (start..end).contains(&frame))
            {
                self.marker_ns = Some(
                    report.playback_ns + frame_duration((frame - start) as usize, rate).as_nanos(),
                );
            }
            self.min_frames = Some(
                self.min_frames
                    .map_or(report.frames, |min| min.min(report.frames)),
            );
            self.max_frames = self.max_frames.max(report.frames);
            self.max_runtime = self.max_runtime.max(report.elapsed);
            self.max_gap = self.max_gap.max(report.gap);
            self.max_lead = self.max_lead.max(report.buffer_lead);
            if report.frames != 0 && report.elapsed > frame_duration(report.frames, rate) {
                self.render_over_period += 1;
            }
            latest = Some(report);
        }
        latest
    }

    fn print(&self, lost: usize) {
        println!("observed_callbacks = {}", self.callbacks);
        println!("callback_frames_min = {}", self.min_frames.unwrap_or(0));
        println!("callback_frames_max = {}", self.max_frames);
        println!("callback_runtime_max_us = {}", self.max_runtime.as_micros());
        println!("callback_gap_max_us = {}", self.max_gap.as_micros());
        println!(
            "callback_predicted_lead_max_us = {}",
            self.max_lead.as_micros()
        );
        println!("render_over_period = {}", self.render_over_period);
        println!("dropped_callback_reports = {lost}");
    }
}
