use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use cpal::{
    DeviceId,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use eframe::egui;
use vasilka_catalog::{Catalog, IndexOptions, Result};
use vasilka_engine::{
    BLOCK_FRAMES, capture,
    capture_device::{CaptureWav, open_input},
};

#[derive(Clone, Debug)]
pub struct Settings {
    pub device: Option<DeviceId>,
    pub seconds: u32,
    pub threshold: f32,
    pub immediate: bool,
    pub buffer_ms: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: None,
            seconds: 300,
            threshold: -60.0,
            immediate: false,
            buffer_ms: 80,
        }
    }
}

enum Command {
    Arm(Settings),
    Toggle,
    Finish(bool),
    Threshold(f32),
}

pub enum Event {
    Sample(Option<Progress>),
    Saved(PathBuf, Option<String>),
    Error(String),
}

pub struct Progress {
    rate: u32,
    frames: u32,
    started: bool,
    paused: bool,
    peak: f32,
    wave: Vec<[f32; 2]>,
}

pub struct Recorder {
    tx: Sender<Command>,
    pub rx: Receiver<Event>,
    pub active: bool,
    pub options: Settings,
    pub progress: Option<Progress>,
    pub discard: bool,
}

impl Recorder {
    pub fn spawn(path: PathBuf, ctx: &egui::Context) -> Self {
        let (tx, commands) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let emit = |event| {
                if events.send(event).is_ok() {
                    ctx.request_repaint();
                }
            };
            let db = Catalog::new(path);
            while let Ok(command) = commands.recv() {
                if let Command::Arm(settings) = command {
                    match record(&db, &settings, &commands, &emit) {
                        Ok(()) => emit(Event::Sample(None)),
                        Err(error) => {
                            emit(Event::Error(error.to_string()));
                            emit(Event::Sample(None));
                        }
                    }
                }
            }
        });
        Self {
            tx,
            rx,
            active: false,
            options: Settings::default(),
            progress: None,
            discard: false,
        }
    }

    pub fn arm(&mut self) {
        if self.active {
            self.finish(false);
        } else {
            self.active = self.tx.send(Command::Arm(self.options.clone())).is_ok();
        }
    }

    pub fn toggle(&self) {
        let _ = self.tx.send(Command::Toggle);
    }

    pub fn finish(&mut self, discard: bool) {
        self.discard = false;
        let _ = self.tx.send(Command::Finish(discard));
    }

    pub fn threshold(&mut self) {
        let _ = self.tx.send(Command::Threshold(self.options.threshold));
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if !self.active {
            return;
        }
        let mut toggle = false;
        let mut stop = false;
        ui.horizontal_wrapped(|ui| {
            let label = self.progress.as_ref().map_or("Opening input…", |p| {
                if p.paused {
                    "Paused"
                } else if p.started && p.frames == 0 {
                    "Waiting for threshold"
                } else if p.started {
                    "Recording"
                } else {
                    "Armed"
                }
            });
            ui.strong(label);
            toggle = ui
                .button(
                    if self
                        .progress
                        .as_ref()
                        .is_some_and(|p| p.started && !p.paused)
                    {
                        "Pause"
                    } else {
                        "Record take"
                    },
                )
                .clicked();
            stop = ui.button("Stop and save").clicked();
            if ui.button("Discard…").clicked() {
                self.discard = true;
            }
            if ui
                .add(
                    egui::DragValue::new(&mut self.options.threshold)
                        .range(-120.0..=0.0)
                        .suffix(" dBFS")
                        .prefix("Trigger "),
                )
                .changed()
            {
                self.threshold();
            }
        });
        if toggle {
            self.toggle();
        }
        if stop {
            self.finish(false);
        }
        let Some(progress) = &self.progress else {
            ui.spinner();
            return;
        };
        ui.horizontal(|ui| {
            let peak = 20.0 * progress.peak.max(1e-6).log10();
            ui.add(
                egui::ProgressBar::new((peak + 60.0) / 60.0)
                    .desired_width(140.0)
                    .text(format!("{peak:.1} dBFS")),
            );
            ui.label(crate::timeline::clock(
                f64::from(progress.frames) / f64::from(progress.rate),
            ));
        });
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 170.0),
            egui::Sense::hover(),
        );
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
        let width = rect.width() / progress.wave.len().max(1) as f32;
        for (index, [a, b]) in progress.wave.iter().copied().enumerate() {
            let x = rect.left() + (index as f32 + 0.5) * width;
            paint.vline(
                x,
                rect.center().y - b * rect.height() * 0.49
                    ..=rect.center().y - a * rect.height() * 0.49,
                egui::Stroke::new(width.clamp(1.0, 3.0), egui::Color32::LIGHT_RED),
            );
        }
    }

    pub fn prompt(&mut self, ctx: &egui::Context) {
        if !self.discard {
            return;
        }
        let modal = egui::Modal::new(egui::Id::new("discard-recording")).show(ctx, |ui| {
            ui.heading("Finish recording?");
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    self.finish(false);
                }
                if ui.button("Discard").clicked() {
                    self.finish(true);
                }
                if ui.button("Keep recording").clicked() {
                    self.discard = false;
                }
            });
        });
        if modal.should_close() {
            self.discard = false;
        }
    }
}

fn record(
    db: &Catalog,
    settings: &Settings,
    commands: &Receiver<Command>,
    emit: &impl Fn(Event),
) -> Result<()> {
    let host = cpal::default_host();
    let device = if let Some(id) = &settings.device {
        host.device_by_id(id)
    } else {
        host.default_input_device()
    }
    .ok_or_else(|| io::Error::other("Input device unavailable"))?;
    let format = device.default_input_config()?;
    let mut config = format.config();
    if let cpal::SupportedBufferSize::Range { min, max } = format.buffer_size() {
        let frames = (config.sample_rate * settings.buffer_ms / 1000).clamp(*min, *max);
        config.buffer_size = cpal::BufferSize::Fixed(frames);
    }
    let frames = u64::from(config.sample_rate) * u64::from(settings.seconds);
    let (control, input, mut blocks) = capture::capture(
        (config.sample_rate as usize / 2).div_ceil(BLOCK_FRAMES),
        frames,
    );
    let error = Arc::new(AtomicBool::new(false));
    let stream = open_input(
        &device,
        config,
        format.sample_format(),
        input,
        error.clone(),
    )?;
    let folder = db.path().with_file_name("recordings");
    std::fs::create_dir_all(&folder)?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let target = folder.join(format!("Recording_{timestamp}.wav"));
    let mut wav = CaptureWav::new(&target, config)?;
    if let Err(error) = stream.play() {
        wav.discard()?;
        return Err(error.into());
    }
    let (mut started, mut paused) = (false, false);
    let mut threshold = settings.threshold;
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut wave = Vec::new();
    let mut first = [0.0_f32; 2];
    let mut count = 0;
    let mut bin = usize::try_from(config.sample_rate / 24)
        .unwrap_or(2000)
        .max(1);
    let mut discard = false;
    loop {
        while let Ok(block) = blocks.pop() {
            wav.append(&block)?;
            for [left, right] in block.frames() {
                first[0] = first[0].min(*left).min(*right);
                first[1] = first[1].max(*left).max(*right);
                count += 1;
                if count == bin {
                    wave.push(first);
                    count = 0;
                    first = [0.0; 2];
                }
            }
        }
        if wave.len() >= 2400 {
            wave = wave
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| [p[0][0].min(p[1][0]), p[0][1].max(p[1][1])])
                .collect();
            bin *= 2;
        }
        if last.elapsed() > Duration::from_millis(32) {
            emit(Event::Sample(Some(Progress {
                rate: config.sample_rate,
                frames: wav.frames,
                started,
                paused,
                peak: control.peak(),
                wave: wave.clone(),
            })));
            last = Instant::now();
        }
        if control.ended() || error.load(Ordering::Acquire) {
            break;
        }
        match commands.recv_timeout(Duration::from_millis(4)) {
            Ok(Command::Toggle) if !started => {
                started = true;
                if settings.immediate {
                    control.start();
                } else {
                    control.arm(10.0_f32.powf(threshold / 20.0));
                }
            }
            Ok(Command::Toggle) => {
                paused = !paused;
                if paused {
                    control.pause();
                } else {
                    control.start();
                }
            }
            Ok(Command::Threshold(db)) => {
                threshold = db;
                if started && !paused && control.frames() == 0 && !settings.immediate {
                    control.arm(10.0_f32.powf(threshold / 20.0));
                }
            }
            Ok(Command::Finish(drop_take)) => {
                discard = drop_take;
                break;
            }
            Ok(Command::Arm(_)) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stream);
    while let Ok(block) = blocks.pop() {
        wav.append(&block)?;
    }
    if discard || wav.frames == 0 {
        wav.discard()?;
        if error.load(Ordering::Acquire) {
            return Err(io::Error::other("Input device disconnected").into());
        }
        return Ok(());
    }
    let failed = control.lost() > 0 || error.load(Ordering::Acquire);
    let path = wav.finish((!failed).then_some(target.as_path()))?;
    if failed {
        return Err(io::Error::other(format!(
            "Capture interrupted. Partial take saved to {}",
            path.display()
        ))
        .into());
    }
    let notice = match db.index_file(&path, IndexOptions::default()) {
        Ok(report) if report.failed == 0 => None,
        Ok(report) => Some(report.errors.join(" · ")),
        Err(error) => Some(error.to_string()),
    };
    emit(Event::Saved(path, notice));
    Ok(())
}
