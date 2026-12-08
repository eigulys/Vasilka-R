//! Diagnostic process-loopback stream. This never selects a microphone or another process.
use std::{
    error::Error,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use rtrb::{Consumer, Producer, RingBuffer};
use vasilka_core::StereoFrame;
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WasapiError, WaveFormat};

#[derive(Default)]
struct Health {
    stop: AtomicBool,
    xruns: AtomicUsize,
    dropped: AtomicUsize,
    failed: AtomicBool,
}

pub struct ProcessCapture {
    health: Arc<Health>,
    pcm: Consumer<StereoFrame>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ProcessCapture {
    pub fn start(rate: u32) -> Result<Self, Box<dyn Error>> {
        let health: Arc<Health> = Arc::default();
        let capacity = rate as usize * 2;
        let (mut writer, mut pcm) = RingBuffer::new(capacity);
        writer
            .write_chunk(capacity)
            .expect("empty monitor ring")
            .commit_all();
        pcm.read_chunk(capacity)
            .expect("allocated monitor ring")
            .commit_all();
        let worker_health = Arc::clone(&health);
        let (ready, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("vasilka-process-loopback".into())
            .spawn(move || {
                if let Err(error) = capture(rate, &mut writer, &worker_health, &ready) {
                    worker_health.failed.store(true, Ordering::Release);
                    let _ = ready.try_send(Err(error.to_string()));
                }
            })?;
        let mut capture = Self {
            health,
            pcm,
            thread: Some(thread),
        };
        match started.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(capture),
            Ok(Err(error)) => Err(io::Error::other(error).into()),
            Err(error) => {
                capture.thread.take();
                Err(io::Error::other(format!("process loopback startup: {error}")).into())
            }
        }
    }

    pub fn drain(&mut self, mut sink: impl FnMut(&[StereoFrame])) {
        if let Ok(chunk) = self.pcm.read_chunk(self.pcm.slots()) {
            let (left, right) = chunk.as_slices();
            sink(left);
            sink(right);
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
}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        self.health.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn capture(
    rate: u32,
    writer: &mut Producer<StereoFrame>,
    health: &Health,
    ready: &mpsc::SyncSender<Result<(), String>>,
) -> Result<(), Box<dyn Error>> {
    wasapi::initialize_mta().ok()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, rate as usize, 2, None);
    let mut device = AudioClient::new_application_loopback_client(std::process::id(), true)?;
    device.initialize_client(
        &format,
        Direction::Capture,
        StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 0,
        },
        None,
    )?;
    let event = device.set_get_eventhandle()?;
    let input = device.get_audiocaptureclient()?;
    let mut bytes = vec![0_u8; rate as usize * 8 * 2];
    let priority = audio_thread_priority::promote_current_thread_to_real_time(rate / 100, rate);
    device.start_stream()?;
    ready.send(Ok(()))?;
    let mut seen = 0_u64;
    let result = (|| {
        while !health.stop.load(Ordering::Acquire) {
            for _ in 0..64 {
                if health.stop.load(Ordering::Acquire)
                    || input.get_next_packet_size()?.unwrap_or(0) == 0
                {
                    break;
                }
                let (read, info) = input.read_from_device(&mut bytes)?;
                let read = read as usize;
                if info.flags.data_discontinuity && seen != 0 {
                    health.xruns.fetch_add(1, Ordering::Relaxed);
                }
                seen += read as u64;
                let send = read.min(writer.slots());
                health.dropped.fetch_add(read - send, Ordering::Relaxed);
                if send > 0
                    && let Ok(mut chunk) = writer.write_chunk(send)
                {
                    let (left, right) = chunk.as_mut_slices();
                    for (dst, src) in left
                        .iter_mut()
                        .chain(right.iter_mut())
                        .zip(bytes[..send * 8].as_chunks::<8>().0)
                    {
                        *dst = [
                            f32::from_le_bytes([src[0], src[1], src[2], src[3]]),
                            f32::from_le_bytes([src[4], src[5], src[6], src[7]]),
                        ];
                    }
                    chunk.commit_all();
                }
            }
            match event.wait_for_event(50) {
                Ok(()) | Err(WasapiError::EventTimeout) => {}
                Err(error) => return Err(error),
            }
        }
        device.stop_stream()?;
        Ok(())
    })();
    if let Ok(priority) = priority {
        let _ = audio_thread_priority::demote_current_thread_from_real_time(priority);
    }
    result?;
    Ok(())
}
