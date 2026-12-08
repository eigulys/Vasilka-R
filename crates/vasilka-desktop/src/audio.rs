use std::{
    collections::VecDeque,
    io,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use cpal::{
    Device, DeviceId, ErrorKind, FromSample, SampleFormat, SizedSample, Stream,
    SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use eframe::egui;
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};
use vasilka_core::StereoFrame;
use vasilka_engine::{
    BLOCK_FRAMES, ScheduledSpan,
    transport::{Control, Renderer, transport},
    worker::{Request, Worker},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output: Option<String>,
    pub input: Option<String>,
    pub rate: u32,
    pub buffer_ms: u32,
    pub auto_buffer: bool,
    pub pause_space: bool,
    pub stop_on_focus_loss: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output: None,
            input: None,
            rate: 48000,
            buffer_ms: 80,
            auto_buffer: true,
            pause_space: false,
            stop_on_focus_loss: false,
        }
    }
}

#[derive(Default)]
pub struct Devices {
    pub output: Vec<(String, String)>,
    pub input: Vec<(String, String)>,
}

pub enum Command {
    Play(u64, Request, f32),
    Test(u64),
    Pause(bool),
    Configure(Settings),
    Devices,
    Stop,
    Gain(f32),
    Reopen,
}

pub enum State {
    Idle,
    Loading,
    Playing(u64),
    Paused(u64),
    Ended,
    Failed(String),
}

pub enum Event {
    Device(String),
    Devices(Devices),
    Level(f32),
    Status(u64, State),
}

pub struct Audio {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
    pub pressure: Arc<AtomicBool>,
}

impl Audio {
    pub fn spawn(ctx: &egui::Context) -> Self {
        let (commands, rx) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        let pressure = Arc::new(AtomicBool::new(false));
        let flag = pressure.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let emit = |event| {
                if tx.send(event).is_ok() {
                    ctx.request_repaint();
                }
            };
            let mut session: Option<Session> = None;
            let mut epoch = 0;
            let mut gain = -18.0;
            let mut match_gain = 0.0;
            let mut settings = Settings::default();
            let mut tone = None;
            let mut paused = false;
            let mut last_level = Instant::now();
            let mut reported_level = 0.0;
            let mut request = None;
            let mut last_position = Instant::now();
            let mut next_retry = Instant::now();
            let mut status = String::new();
            loop {
                let command = match rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(Command::Test(id)) => {
                        if tone.is_none() {
                            match test_tone() {
                                Ok(file) => tone = Some(file),
                                Err(error) => {
                                    emit(Event::Status(id, State::Failed(error.to_string())))
                                }
                            }
                        }
                        if let Some(tone) = &tone {
                            Ok(Command::Play(
                                id,
                                Request {
                                    file: tone.path().to_path_buf(),
                                    start: 0,
                                    end: None,
                                    repeat_from: None,
                                    smooth_start: true,
                                    cache: true,
                                    skip_silence: false,
                                    semitones: 0,
                                    envelopes: None,
                                },
                                -12.0,
                            ))
                        } else {
                            continue;
                        }
                    }
                    other => other,
                };
                match command {
                    Ok(Command::Gain(db)) => {
                        gain = db;
                        if let Some(device) = &session {
                            device.gain(gain + match_gain);
                        }
                    }
                    Ok(Command::Devices) => emit(Event::Devices(devices())),
                    Ok(Command::Configure(next)) => {
                        settings = next;
                        session = None;
                        request = None;
                        paused = false;
                        next_retry = Instant::now();
                    }
                    Ok(Command::Pause(value)) => {
                        paused = value;
                        if let Some(device) = &mut session {
                            device.control.pause(paused);
                        }
                    }
                    Ok(Command::Test(_)) => unreachable!(),
                    Ok(Command::Stop) => {
                        paused = false;
                        if let Some(device) = &mut session {
                            device.worker.stop();
                            device.timeline.clear();
                        }
                        flag.store(false, Relaxed);
                        request = None;
                    }
                    Ok(Command::Reopen) => {
                        session = None;
                        request = None;
                        next_retry = Instant::now();
                    }
                    Ok(Command::Play(id, play, modifier)) => {
                        request = None;
                        paused = false;
                        match_gain = modifier;
                        if session.is_none() {
                            epoch += 1;
                            match Session::open(epoch, gain + match_gain, &settings) {
                                Ok(device) => session = Some(device),
                                Err(error) => {
                                    next_retry = Instant::now() + Duration::from_secs(2);
                                    emit(Event::Status(id, State::Failed(error.to_string())));
                                }
                            }
                        }
                        if let Some(device) = &mut session {
                            device.timeline.clear();
                            device.gain(gain + match_gain);
                            let generation = device.worker.play(play);
                            request = Some((id, generation));
                            emit(Event::Status(id, State::Loading));
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }

                if session.is_none() && Instant::now() >= next_retry {
                    epoch += 1;
                    match Session::open(epoch, gain + match_gain, &settings) {
                        Ok(device) => session = Some(device),
                        Err(error) => {
                            let message = format!("Audio unavailable · {error}");
                            if status != message {
                                status = message;
                                emit(Event::Device(status.clone()));
                            }
                            next_retry = Instant::now() + Duration::from_secs(2);
                        }
                    }
                }
                let Some(device) = &mut session else {
                    flag.store(false, Relaxed);
                    continue;
                };
                if status != device.label {
                    status.clone_from(&device.label);
                    emit(Event::Device(status.clone()));
                }
                if device.failed.load(Relaxed)
                    || device.last_callback.elapsed() > Duration::from_secs(3)
                {
                    if let Some((id, _)) = request.take() {
                        emit(Event::Status(
                            id,
                            State::Failed("Audio device disconnected".into()),
                        ));
                    }
                    status = "Reopening audio output…".into();
                    emit(Event::Device(status.clone()));
                    session = None;
                    flag.store(false, Relaxed);
                    next_retry = Instant::now() + Duration::from_millis(500);
                    continue;
                }
                device.drain(request.map(|(_, generation)| generation), &flag);
                if last_level.elapsed() >= Duration::from_millis(45)
                    && (request.is_some() || device.level != reported_level)
                {
                    reported_level = device.level;
                    emit(Event::Level(device.level));
                    last_level = Instant::now();
                }
                if let Some((id, generation)) = request {
                    while let Some((failed, error)) = device.worker.error() {
                        if failed == generation {
                            device.worker.stop();
                            emit(Event::Status(id, State::Failed(error)));
                            request = None;
                        }
                    }
                    if request.is_none() {
                        continue;
                    }
                    let now = Instant::now();
                    if device.control.completed() == generation && device.timeline.is_empty() {
                        emit(Event::Status(id, State::Ended));
                        request = None;
                    } else if !paused
                        && last_position.elapsed() >= Duration::from_millis(16)
                        && let Some((stamp, span)) = device.timeline.front()
                        && *stamp <= now
                    {
                        let offset = (now.duration_since(*stamp).as_secs_f64()
                            * f64::from(device.rate.get()))
                            as u64;
                        if let Some(source) = span
                            .source
                            .advance(offset.min(span.frames.saturating_sub(1) as u64))
                        {
                            emit(Event::Status(id, State::Playing(source.frame.0)));
                        }
                        last_position = now;
                    }
                }
            }
        });
        Self {
            commands,
            events,
            pressure,
        }
    }
}

struct Callback {
    at: Instant,
    lead: Duration,
    first: u64,
    end: u64,
    low_reserve: bool,
    peak: f32,
}

struct Session {
    _stream: Stream,
    epoch: u64,
    worker: Worker,
    control: Control,
    rate: NonZeroU32,
    reports: Consumer<Callback>,
    spans: Consumer<ScheduledSpan>,
    timeline: VecDeque<(Instant, ScheduledSpan)>,
    failed: Arc<AtomicBool>,
    last_callback: Instant,
    label: String,
    level: f32,
}

impl Session {
    fn open(epoch: u64, gain: f32, settings: &Settings) -> Result<Self> {
        let host = cpal::default_host();
        let device = if let Some(name) = &settings.output {
            host.device_by_id(&name.parse::<DeviceId>()?)
        } else {
            host.default_output_device()
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "No default output device"))?;
        let format = select_config(&device, settings.rate)?;
        let rate = NonZeroU32::new(format.sample_rate())
            .ok_or_else(|| io::Error::other("Invalid device rate"))?;
        let millis = if settings.auto_buffer {
            if cfg!(windows) { 20 } else { 80 }
        } else {
            settings.buffer_ms.clamp(10, 1000)
        };
        let frames = rate.get().saturating_mul(millis) / 1000;
        let mut config = format.config();
        if let cpal::SupportedBufferSize::Range { min, max } = format.buffer_size() {
            config.buffer_size = cpal::BufferSize::Fixed(frames.clamp(*min, *max));
        }
        let period = frames as usize;
        let (control, feeds, renderer, spans) = transport(rate.get(), epoch, period, 4096);
        let worker = Worker::spawn(control.clone(), feeds, rate, period)?;
        control.gain(10.0_f32.powf(gain / 20.0));
        let (tx, reports) = RingBuffer::new(256);
        let failed = Arc::new(AtomicBool::new(false));
        let stream = open_stream(
            &device,
            format.sample_format(),
            config,
            renderer,
            tx,
            failed.clone(),
        )?;
        stream.play()?;
        let label = format!("{} · {} Hz", device.description()?.name(), rate);
        Ok(Self {
            _stream: stream,
            epoch,
            worker,
            control,
            rate,
            reports,
            spans,
            timeline: VecDeque::new(),
            failed,
            last_callback: Instant::now(),
            label,
            level: 0.0,
        })
    }

    fn gain(&self, db: f32) {
        self.control.gain(10.0_f32.powf(db / 20.0));
    }

    fn drain(&mut self, generation: Option<u64>, pressure: &AtomicBool) {
        let now = Instant::now();
        while let Ok(report) = self.reports.pop() {
            self.last_callback = report.at;
            self.level = self.level.mul_add(0.92, 0.0).max(report.peak);
            if self.level < 0.00001 {
                self.level = 0.0;
            }
            pressure.store(generation.is_some() && report.low_reserve, Relaxed);
            while self
                .spans
                .peek()
                .is_ok_and(|span| span.device_frame < report.end)
            {
                let Ok(span) = self.spans.pop() else { break };
                if span.epoch == self.epoch && generation == Some(span.generation) {
                    let lead = report.lead
                        + Duration::from_secs_f64(
                            span.device_frame.saturating_sub(report.first) as f64
                                / f64::from(self.rate.get()),
                        );
                    if let Some(at) = report.at.checked_add(lead) {
                        self.timeline.push_back((at, span));
                    }
                }
            }
        }
        while self.timeline.front().is_some_and(|(at, span)| {
            now.saturating_duration_since(*at).as_secs_f64() * f64::from(self.rate.get())
                >= span.frames as f64
        }) {
            self.timeline.pop_front();
        }
    }
}

fn select_config(device: &Device, requested: u32) -> Result<SupportedStreamConfig> {
    let default = device.default_output_config()?;
    if !(1..=2).contains(&default.channels()) {
        return Err(io::Error::other("Output must have one or two channels").into());
    }
    let preferred = if default.sample_rate() == requested {
        None
    } else {
        device
            .supported_output_configs()
            .ok()
            .and_then(|mut configs| {
                configs.find_map(|config| {
                    (config.channels() == default.channels()
                        && config.sample_format() == default.sample_format())
                    .then(|| config.try_with_sample_rate(requested))
                    .flatten()
                })
            })
    };
    Ok(preferred.unwrap_or(default))
}

fn open_stream(
    device: &Device,
    format: SampleFormat,
    config: cpal::StreamConfig,
    renderer: Renderer,
    reports: Producer<Callback>,
    failed: Arc<AtomicBool>,
) -> Result<Stream> {
    let error = move |error: cpal::Error| {
        if !matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
            failed.store(true, Relaxed);
        }
    };
    let stream = match format {
        SampleFormat::F32 => typed::<f32>(device, config, renderer, reports, error),
        SampleFormat::F64 => typed::<f64>(device, config, renderer, reports, error),
        SampleFormat::I16 => typed::<i16>(device, config, renderer, reports, error),
        SampleFormat::I24 => typed::<cpal::I24>(device, config, renderer, reports, error),
        SampleFormat::I32 => typed::<i32>(device, config, renderer, reports, error),
        SampleFormat::U16 => typed::<u16>(device, config, renderer, reports, error),
        other => return Err(io::Error::other(format!("Unsupported output format {other}")).into()),
    }?;
    Ok(stream)
}

fn typed<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: cpal::StreamConfig,
    mut renderer: Renderer,
    mut reports: Producer<Callback>,
    error: impl FnMut(cpal::Error) + Send + 'static,
) -> std::result::Result<Stream, cpal::Error> {
    let channels = config.channels as usize;
    let mut scratch: [StereoFrame; BLOCK_FRAMES] = [[0.0; 2]; BLOCK_FRAMES];
    device.build_output_stream(
        config,
        move |data: &mut [T], info| {
            let at = Instant::now();
            let time = info.timestamp();
            let first = renderer.stats().device_frames;
            let mut peak = 0.0_f32;
            let mut blocks = data.chunks_exact_mut(BLOCK_FRAMES * channels);
            for block in blocks.by_ref() {
                peak = peak.max(render_block(block, channels, &mut scratch, &mut renderer));
            }
            peak = peak.max(render_block(
                blocks.into_remainder(),
                channels,
                &mut scratch,
                &mut renderer,
            ));
            let _ = reports.push(Callback {
                at,
                lead: time.playback.duration_since(time.callback),
                first,
                end: renderer.stats().device_frames,
                low_reserve: renderer.low_pcm_reserve(),
                peak,
            });
        },
        error,
        None,
    )
}

fn render_block<T: SizedSample + FromSample<f32>>(
    block: &mut [T],
    channels: usize,
    scratch: &mut [StereoFrame; BLOCK_FRAMES],
    renderer: &mut Renderer,
) -> f32 {
    let frames = &mut scratch[..block.len() / channels];
    if !frames.is_empty() {
        renderer.render(frames);
    }
    let mut output = block.chunks_exact_mut(channels);
    let convert = |sample: f32| T::from_sample(sample.clamp(-1.0, 1.0 - f32::EPSILON / 2.0));
    let mut peak = 0.0_f32;
    for (&[left, right], dst) in frames.iter().zip(output.by_ref()) {
        peak = peak.max(left.abs()).max(right.abs());
        if let [mono] = dst {
            *mono = convert(left * 0.5 + right * 0.5);
        } else {
            dst[0] = convert(left);
            dst[1] = convert(right);
        }
    }
    output.into_remainder().fill(T::EQUILIBRIUM);
    peak
}

fn devices() -> Devices {
    let host = cpal::default_host();
    let collect = |devices: Vec<Device>| {
        devices
            .into_iter()
            .filter_map(|device| {
                let id = device.id().ok()?.to_string();
                let name = format!(
                    "{} · {}",
                    device.description().ok()?.name(),
                    host.id().name()
                );
                Some((id, name))
            })
            .collect()
    };
    Devices {
        output: collect(
            host.output_devices()
                .map(|devices| devices.collect())
                .unwrap_or_default(),
        ),
        input: collect(
            host.input_devices()
                .map(|devices| devices.collect())
                .unwrap_or_default(),
        ),
    }
}

fn test_tone() -> Result<tempfile::NamedTempFile> {
    let rate = 48000;
    let clip = vasilka_media::Clip {
        rate,
        channels: 1,
        markers: Default::default(),
        data: (0..rate / 2)
            .map(|frame| {
                let time = frame as f32 / rate as f32;
                0.2 * (time * 440.0 * std::f32::consts::TAU).sin()
                    * (time * 100.0).min(1.0)
                    * ((0.5 - time) * 100.0).min(1.0)
            })
            .collect(),
    };
    let mut file = tempfile::Builder::new().suffix(".wav").tempfile()?;
    clip.write_wav(file.as_file_mut(), vasilka_media::Encoding::Float32)?;
    Ok(file)
}
