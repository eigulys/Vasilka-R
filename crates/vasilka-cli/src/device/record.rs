use super::*;
use std::path::PathBuf;
use vasilka_engine::{
    capture,
    capture_device::{CaptureWav, open_input},
};

#[derive(Args)]
pub struct RecordArgs {
    destination: PathBuf,
    #[arg(long, default_value_t = 3)]
    seconds: u32,
    #[arg(long)]
    device: Option<DeviceId>,
    #[arg(long)]
    immediate: bool,
    #[arg(long, default_value_t = -60.0, allow_negative_numbers = true)]
    threshold_db: f32,
}

pub fn run(args: RecordArgs) -> Result<(), Box<dyn Error>> {
    if !(1..=300).contains(&args.seconds) || !(-120.0..=0.0).contains(&args.threshold_db) {
        return Err(io::Error::other("invalid capture duration or threshold").into());
    }
    let host = cpal::default_host();
    let device = if let Some(id) = &args.device {
        host.device_by_id(id)
    } else {
        host.default_input_device()
    }
    .ok_or_else(|| io::Error::other("no matching input device"))?;
    let selected = device.default_input_config()?;
    let config = selected.config();
    if !(1..=2).contains(&config.channels) || !(8_000..=384_000).contains(&config.sample_rate) {
        return Err(io::Error::other("capture requires mono or stereo at a supported rate").into());
    }
    let max_frames = config.sample_rate as u64 * args.seconds as u64;
    let (control, input, mut blocks) = capture::capture(
        (config.sample_rate as usize / 2)
            .div_ceil(BLOCK_FRAMES)
            .max(4),
        max_frames,
    );
    let error = Arc::new(AtomicBool::new(false));
    let stream = open_input(
        &device,
        config,
        selected.sample_format(),
        input,
        Arc::clone(&error),
    )?;

    let mut wav = CaptureWav::new(&args.destination, config)?;
    println!("staging_wav = {}", wav.path().display());
    if args.immediate {
        control.start();
    } else {
        control.arm(10.0_f32.powf(args.threshold_db / 20.0));
    }
    stream.play()?;
    let started = Instant::now();
    loop {
        while let Ok(block) = blocks.pop() {
            wav.append(&block)?;
        }
        if control.ended()
            || error.load(Ordering::Acquire)
            || started.elapsed() > Duration::from_secs(u64::from(args.seconds) + 10)
        {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    drop(stream);
    while let Ok(block) = blocks.pop() {
        wav.append(&block)?;
    }
    let interrupted = error.load(Ordering::Acquire) || control.lost() != 0 || !control.ended();
    println!("recorded_frames = {}", wav.frames);
    println!("capture_dropped_frames = {}", control.lost());
    let path = wav.finish((!interrupted).then_some(args.destination.as_path()))?;
    println!(
        "{} = {}",
        if interrupted {
            "partial_wav"
        } else {
            "recording_wav"
        },
        path.display()
    );
    if interrupted {
        return Err(io::Error::other("capture interrupted; see the partial recording path").into());
    }
    Ok(())
}
