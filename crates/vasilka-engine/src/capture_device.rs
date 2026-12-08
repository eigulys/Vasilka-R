use crate::{
    BLOCK_FRAMES,
    capture::{Input, InputBlock},
};
use cpal::{
    Device, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::DeviceTrait,
};
use std::{
    io::{self, BufWriter, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub fn open_input(
    device: &Device,
    config: StreamConfig,
    format: SampleFormat,
    input: Input,
    error: Arc<AtomicBool>,
) -> io::Result<Stream> {
    if !(1..=2).contains(&config.channels) || !(8000..=384000).contains(&config.sample_rate) {
        return Err(io::Error::other(
            "Capture requires mono or stereo at a supported rate",
        ));
    }
    let stream = match format {
        SampleFormat::F32 => input_stream::<f32>(device, config, input, error),
        SampleFormat::F64 => input_stream::<f64>(device, config, input, error),
        SampleFormat::I16 => input_stream::<i16>(device, config, input, error),
        SampleFormat::I24 => input_stream::<cpal::I24>(device, config, input, error),
        SampleFormat::I32 => input_stream::<i32>(device, config, input, error),
        SampleFormat::U16 => input_stream::<u16>(device, config, input, error),
        _ => {
            return Err(io::Error::other(format!(
                "Unsupported capture format {format}"
            )));
        }
    };
    stream.map_err(io::Error::other)
}

pub fn input_stream<T: SizedSample>(
    device: &Device,
    config: StreamConfig,
    mut input: Input,
    error: Arc<AtomicBool>,
) -> Result<Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            let mut pcm = [[0.0; 2]; BLOCK_FRAMES];
            for block in data.chunks(channels * BLOCK_FRAMES) {
                let frames = block.len() / channels;
                for (target, frame) in pcm[..frames].iter_mut().zip(block.chunks_exact(channels)) {
                    *target = [
                        f32::from_sample(frame[0]),
                        f32::from_sample(frame[channels - 1]),
                    ];
                }
                input.push(&pcm[..frames]);
            }
        },
        move |event| {
            if !matches!(event.kind(), ErrorKind::RealtimeDenied | ErrorKind::Xrun) {
                error.store(true, Ordering::Release);
            }
        },
        None,
    )
}

pub struct CaptureWav {
    file: BufWriter<tempfile::NamedTempFile>,
    pub frames: u32,
    rate: u32,
    channels: u16,
    takes: Vec<u32>,
    checkpoint: u32,
}

impl CaptureWav {
    pub fn new(destination: &std::path::Path, config: StreamConfig) -> io::Result<Self> {
        if destination.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "capture destination exists",
            ));
        }
        let directory = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let file = tempfile::Builder::new()
            .prefix("vasilka-")
            .suffix(".partial.wav")
            .disable_cleanup(true)
            .tempfile_in(directory)?;
        let mut writer = Self {
            file: BufWriter::new(file),
            frames: 0,
            rate: config.sample_rate,
            channels: config.channels,
            takes: Vec::new(),
            checkpoint: 0,
        };
        writer.header(0, 0)?;
        Ok(writer)
    }

    pub fn path(&self) -> &Path {
        self.file.get_ref().path()
    }

    pub fn discard(self) -> io::Result<()> {
        let file = self.file.into_parts().0;
        file.close()
    }

    fn header(&mut self, bytes: u32, extra: u32) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(b"RIFF")?;
        self.file.write_all(&(36 + bytes + extra).to_le_bytes())?;
        self.file.write_all(b"WAVEfmt ")?;
        self.file.write_all(&16_u32.to_le_bytes())?;
        self.file.write_all(&1_u16.to_le_bytes())?;
        self.file.write_all(&self.channels.to_le_bytes())?;
        self.file.write_all(&self.rate.to_le_bytes())?;
        self.file
            .write_all(&(self.rate * u32::from(self.channels) * 2).to_le_bytes())?;
        self.file.write_all(&(self.channels * 2).to_le_bytes())?;
        self.file.write_all(&16_u16.to_le_bytes())?;
        self.file.write_all(b"data")?;
        self.file.write_all(&bytes.to_le_bytes())
    }

    pub fn append(&mut self, block: &InputBlock) -> io::Result<()> {
        if block.new_take {
            self.takes.push(self.frames);
        }
        for frame in block.frames() {
            for &sample in &frame[..usize::from(self.channels)] {
                let value = (sample.clamp(-1.0, 1.0) * 32768.0).round() as i16;
                self.file.write_all(&value.to_le_bytes())?;
            }
        }
        self.frames += block.frames().len() as u32;
        if self.frames - self.checkpoint >= self.rate {
            let bytes = self.frames * u32::from(self.channels) * 2;
            self.header(bytes, 0)?;
            self.file.seek(SeekFrom::Start(44 + u64::from(bytes)))?;
            self.checkpoint = self.frames;
        }
        Ok(())
    }

    pub fn finish(mut self, final_path: Option<&Path>) -> io::Result<PathBuf> {
        let bytes = self.frames * u32::from(self.channels) * 2;
        self.file.seek(SeekFrom::Start(44 + u64::from(bytes)))?;
        let mut extra = 0;
        if !self.takes.is_empty() {
            let cue_size = 4 + 24 * self.takes.len() as u32;
            self.file.write_all(b"cue ")?;
            self.file.write_all(&cue_size.to_le_bytes())?;
            self.file
                .write_all(&(self.takes.len() as u32).to_le_bytes())?;
            for (index, position) in self.takes.iter().enumerate() {
                self.file.write_all(&(index as u32 + 1).to_le_bytes())?;
                self.file.write_all(&position.to_le_bytes())?;
                self.file.write_all(b"data")?;
                self.file.write_all(&[0; 8])?;
                self.file.write_all(&position.to_le_bytes())?;
            }
            extra = cue_size + 8;
            let labels: Vec<_> = (1..=self.takes.len())
                .map(|take| format!("Take {take}\0"))
                .collect();
            let list_size = 4 + labels
                .iter()
                .map(|label| {
                    let size = 4 + label.len() as u32;
                    8 + size + size % 2
                })
                .sum::<u32>();
            self.file.write_all(b"LIST")?;
            self.file.write_all(&list_size.to_le_bytes())?;
            self.file.write_all(b"adtl")?;
            for (index, label) in labels.iter().enumerate() {
                let size = 4 + label.len() as u32;
                self.file.write_all(b"labl")?;
                self.file.write_all(&size.to_le_bytes())?;
                self.file.write_all(&(index as u32 + 1).to_le_bytes())?;
                self.file.write_all(label.as_bytes())?;
                if !size.is_multiple_of(2) {
                    self.file.write_all(&[0])?;
                }
            }
            extra += 8 + list_size;
        }
        self.header(bytes, extra)?;
        self.file.flush()?;
        self.file.get_ref().as_file().sync_all()?;
        let file = self.file.into_inner()?;
        if let Some(path) = final_path {
            file.persist_noclobber(path).map_err(|error| {
                io::Error::other(format!(
                    "{}; capture available at {}",
                    error.error,
                    error.file.path().display()
                ))
            })?;
            Ok(path.to_path_buf())
        } else {
            Ok(file.path().to_path_buf())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture;
    use cpal::BufferSize;
    use std::fs;
    use vasilka_media::PcmSource;

    fn new_writer(path: &Path) -> CaptureWav {
        CaptureWav::new(
            path,
            StreamConfig {
                channels: 2,
                sample_rate: 48_000,
                buffer_size: BufferSize::Default,
            },
        )
        .unwrap()
    }

    #[test]
    fn finalizes_pcm_and_take_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("take.wav");
        let mut wav = new_writer(&path);
        let (control, mut input, mut blocks) = capture::capture(2, 4);
        control.start();
        input.push(&[[0.25, -0.5]; 4]);
        wav.append(&blocks.pop().unwrap()).unwrap();
        wav.finish(Some(&path)).unwrap();
        let info = PcmSource::open(&path).unwrap().info();
        assert_eq!(info.frames, Some(4));
        assert_eq!(info.bits_per_sample, Some(16));
        assert!(
            fs::read(path)
                .unwrap()
                .windows(7)
                .any(|bytes| bytes == b"Take 1\0")
        );
    }

    #[test]
    fn keeps_partial_when_another_writer_creates_destination() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("take.wav");
        let wav = new_writer(&path);
        let partial = wav.path().to_path_buf();
        fs::write(&path, "other file").unwrap();
        assert!(wav.finish(Some(&path)).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"other file");
        assert!(partial.exists());
    }
}
