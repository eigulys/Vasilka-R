#![forbid(unsafe_code)]

//! Source format probing and incremental PCM decoding.

mod aiff;
mod ffmpeg;
mod playback;
mod wave;

mod editing;
mod effects;
pub use editing::{Clip, Encoding};
pub use effects::{
    Band, Effect, EnvelopePoint, Envelopes, Filter, envelope_frame, envelope_segment, response_db,
    shared_crossing, spectrum,
};
pub use ffmpeg::ffmpeg_program;
pub use playback::PlaybackSource;
pub use wave::{Cue, WaveMarkers, wave_creation_year, wave_has_no_audio, wave_markers};

use std::{fs::File, io, path::Path};

use symphonia::{
    core::{
        audio::{Channels, SampleBuffer},
        codecs::{CODEC_TYPE_NULL, Decoder, DecoderOptions},
        errors::Error,
        formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
        io::{MediaSourceStream, MediaSourceStreamOptions},
        meta::MetadataOptions,
        probe::Hint,
    },
    default::{get_codecs, get_probe},
};
use vasilka_core::StereoFrame;

#[derive(Clone, Copy, Debug)]
pub struct MediaInfo {
    pub sample_rate: u32,
    pub channels: Channels,
    pub bits_per_sample: Option<u32>,
    pub frames: Option<u64>,
}

pub struct PcmSource {
    path: std::path::PathBuf,
    backend: Backend,
}

enum Backend {
    Native(Box<NativeSource>),
    Ffmpeg(Box<ffmpeg::Source>),
}

impl PcmSource {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let native = open_native(path);
        let backend = match native {
            Ok(native) => Backend::Native(Box::new(native)),
            Err(error) if can_fallback(&error) => match ffmpeg::Source::open(path) {
                Ok(source) => Backend::Ffmpeg(Box::new(source)),
                Err(Error::IoError(missing)) if missing.kind() == io::ErrorKind::NotFound => {
                    return Err(error);
                }
                Err(failure) => return Err(failure),
            },
            Err(error) => return Err(error),
        };
        Ok(Self {
            path: path.into(),
            backend,
        })
    }

    /// Checks the current file by decoding its first playable frame.
    pub fn can_start_playback(path: &Path) -> bool {
        Self::open(path).is_ok_and(|mut source| {
            source
                .read_stereo(&mut [[0.0; 2]])
                .is_ok_and(|frames| frames != 0)
        })
    }

    pub fn open_native(path: &Path) -> Result<Self, Error> {
        Ok(Self {
            path: path.into(),
            backend: Backend::Native(Box::new(open_native(path)?)),
        })
    }

    pub fn info(&self) -> MediaInfo {
        match &self.backend {
            Backend::Native(s) => s.info(),
            Backend::Ffmpeg(s) => s.info,
        }
    }

    pub fn codec(&self) -> &str {
        match &self.backend {
            Backend::Native(s) => s.codec(),
            Backend::Ffmpeg(s) => &s.codec,
        }
    }

    pub fn decoder(&self) -> &'static str {
        match &self.backend {
            Backend::Native(_) => "symphonia-0.5.5",
            Backend::Ffmpeg(_) => "ffmpeg-f32le",
        }
    }

    pub fn gapless_trim(&self) -> (Option<u32>, Option<u32>) {
        match &self.backend {
            Backend::Native(s) => s.gapless_trim(),
            Backend::Ffmpeg(_) => (None, None),
        }
    }

    pub fn read_interleaved(&mut self, output: &mut [f32]) -> Result<usize, Error> {
        match &mut self.backend {
            Backend::Native(s) => s.read_interleaved(output),
            Backend::Ffmpeg(s) => s.read(output),
        }
    }

    pub fn read_stereo(&mut self, output: &mut [StereoFrame]) -> Result<usize, Error> {
        match &mut self.backend {
            Backend::Native(s) => s.read_stereo(output),
            Backend::Ffmpeg(s) => s.read_stereo(output),
        }
    }

    pub fn seek_stereo(&mut self, frame: u64) -> Result<(), Error> {
        self.seek_interleaved_cancellable(frame, &|| false)
    }

    pub fn seek_interleaved_cancellable(
        &mut self,
        frame: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), Error> {
        if let Backend::Native(native) = &mut self.backend
            && native.fast_seek
        {
            return native.seek_stereo(frame);
        }
        // Packet-level seeks may discard codec history or container gapless trimming.
        // Restart these codecs and count decoded frames on the same timeline as linear playback.
        let mut source = Self::open(&self.path)?;
        let channels = source.info().channels.count();
        let mut block = vec![0.0; 4096 * channels];
        let mut discarded = 0;
        while discarded < frame {
            if cancelled() {
                return Err(Error::IoError(std::io::ErrorKind::Interrupted.into()));
            }
            let ask = (frame - discarded).min(4096) as usize;
            let read = source.read_interleaved(&mut block[..ask * channels])?;
            if read == 0 {
                return Err(Error::DecodeError("seek extends beyond decoded audio"));
            }
            discarded += read as u64;
        }
        *self = source;
        Ok(())
    }
}

fn open_native(path: &Path) -> Result<NativeSource, Error> {
    match NativeSource::open(path) {
        Err(error @ Error::DecodeError("wav: malformed fmt_ieee chunk")) => {
            match wave::padded_float_payload(path)? {
                Some(payload) => NativeSource::from_source(Box::new(payload), Some("wav")),
                None => Err(error),
            }
        }
        Err(error) if can_fallback(&error) => match wave::vorbis_payload(path)? {
            Some(payload) => NativeSource::from_source(Box::new(payload), Some("ogg")),
            None => Err(error),
        },
        result => result,
    }
}

pub fn is_audio_candidate(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav"
                    | "aif"
                    | "aiff"
                    | "aifc"
                    | "flac"
                    | "fla"
                    | "ogg"
                    | "opus"
                    | "mp2"
                    | "mp3"
                    | "aac"
                    | "au"
                    | "caf"
                    | "mp4"
                    | "mp4a"
                    | "m4a"
                    | "snd"
                    | "wma"
            )
        })
}

fn can_fallback(error: &Error) -> bool {
    match error {
        Error::Unsupported(_) | Error::DecodeError(_) => true,
        Error::IoError(error) => error.kind() == io::ErrorKind::UnexpectedEof,
        _ => false,
    }
}

struct NativeSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    start_ts: u64,
    frame_timebase: bool,
    info: MediaInfo,
    scratch: Option<SampleBuffer<f32>>,
    consumed_samples: usize,
    decoded_frames: u64,
    ended: bool,
    codec: String,
    delay: Option<u32>,
    padding: Option<u32>,
    fast_seek: bool,
}

impl NativeSource {
    fn open(path: &Path) -> Result<Self, Error> {
        Self::from_source(
            aiff::source(File::open(path)?)?,
            path.extension().and_then(|ext| ext.to_str()),
        )
    }

    fn from_source(
        source: Box<dyn symphonia::core::io::MediaSource>,
        extension: Option<&str>,
    ) -> Result<Self, Error> {
        let stream = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }
        let format = get_probe()
            .format(
                &hint,
                stream,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )?
            .format;
        let track = format
            .default_track()
            .filter(|track| track.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or(Error::Unsupported("no supported audio track"))?;
        let params = &track.codec_params;
        let codec_type = params.codec;
        let frame_timebase = params.time_base.is_none_or(|tb| {
            u64::from(tb.numer) * u64::from(params.sample_rate.unwrap_or(0)) == u64::from(tb.denom)
        });
        let fast_seek = frame_timebase
            && (codec_type == symphonia::core::codecs::CODEC_TYPE_FLAC || is_pcm(codec_type));
        let info = MediaInfo {
            sample_rate: params
                .sample_rate
                .filter(|&rate| rate != 0)
                .ok_or(Error::DecodeError("missing source sample rate"))?,
            channels: params
                .channels
                .ok_or(Error::Unsupported("missing source channel layout"))?,
            bits_per_sample: params.bits_per_sample,
            frames: if fast_seek { params.n_frames } else { None },
        };
        let decoder = get_codecs().make(params, &DecoderOptions::default())?;
        let codec = get_codecs().get_codec(codec_type).map_or_else(
            || format!("{codec_type:?}"),
            |codec| codec.short_name.into(),
        );
        let (delay, padding) = (params.delay, params.padding);

        Ok(Self {
            track_id: track.id,
            start_ts: params.start_ts,
            frame_timebase,
            format,
            decoder,
            info,
            scratch: None,
            consumed_samples: 0,
            decoded_frames: 0,
            ended: false,
            codec,
            delay,
            padding,
            fast_seek,
        })
    }

    pub fn info(&self) -> MediaInfo {
        self.info
    }

    pub fn codec(&self) -> &str {
        &self.codec
    }

    pub fn gapless_trim(&self) -> (Option<u32>, Option<u32>) {
        (self.delay, self.padding)
    }

    /// Read native interleaved channels. The output must hold a whole number of frames.
    pub fn read_interleaved(&mut self, output: &mut [f32]) -> Result<usize, Error> {
        let channels = self.info.channels.count();
        if !output.len().is_multiple_of(channels) {
            return Err(Error::DecodeError("unaligned PCM output buffer"));
        }
        let mut written = 0;
        while written < output.len() {
            if let Some(scratch) = self.scratch.as_ref() {
                let samples = &scratch.samples()[self.consumed_samples..];
                let used = samples.len().min(output.len() - written);
                let samples = &samples[..used];
                if samples.iter().any(|sample| !sample.is_finite()) {
                    return Err(Error::DecodeError("nonfinite audio sample"));
                }
                output[written..written + used].copy_from_slice(samples);
                self.consumed_samples += used;
                written += used;
            }
            if written == output.len() || !self.decode_packet()? {
                break;
            }
        }
        Ok(written / channels)
    }

    /// Seek the demuxer to a packet and discard its prefix to the exact frame.
    pub fn seek_stereo(&mut self, frame: u64) -> Result<(), Error> {
        if self.decoded_frames == 0 && frame == 0 && !self.ended {
            return Ok(());
        }
        if !self.frame_timebase {
            return Err(Error::Unsupported(
                "source timestamps do not use PCM frame units",
            ));
        }
        let ts = self
            .start_ts
            .checked_add(frame)
            .ok_or(Error::DecodeError("source seek timestamp overflow"))?;
        let result = self.format.seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts,
                track_id: self.track_id,
            },
        )?;
        let actual = result
            .actual_ts
            .checked_sub(self.start_ts)
            .filter(|&position| position <= frame)
            .ok_or(Error::DecodeError(
                "decoder seek missed requested source frame",
            ))?;
        self.decoder.reset();
        self.consumed_samples = self.scratch.as_ref().map_or(0, SampleBuffer::len);
        self.decoded_frames = actual;
        self.ended = false;
        let mut skip = frame - actual;
        let mut scratch = [[0.0; 2]; 512];
        while skip != 0 {
            let count = skip.min(scratch.len() as u64) as usize;
            if self.read_stereo(&mut scratch[..count])? != count {
                return Err(Error::DecodeError("source ended before start frame"));
            }
            skip -= count as u64;
        }
        Ok(())
    }

    /// Fills up to the supplied frame count, duplicating supported mono layouts.
    /// Retains only the current decoder packet and reusable conversion scratch.
    pub fn read_stereo(&mut self, output: &mut [StereoFrame]) -> Result<usize, Error> {
        let stereo = Channels::FRONT_LEFT | Channels::FRONT_RIGHT;
        let mono = [Channels::FRONT_LEFT, Channels::FRONT_CENTRE];
        let channels = self.info.channels;
        if channels != stereo && !mono.contains(&channels) {
            return Err(Error::Unsupported("rendering requires mono or L/R stereo"));
        }

        let channels = channels.count();
        let mut written = 0;
        while written < output.len() {
            if let Some(scratch) = self.scratch.as_ref() {
                let samples = &scratch.samples()[self.consumed_samples..];
                let available = (samples.len() / channels).min(output.len() - written);
                let used = available * channels;
                for (frame, input) in output[written..written + available]
                    .iter_mut()
                    .zip(samples[..used].chunks_exact(channels))
                {
                    if input.iter().any(|sample| !sample.is_finite()) {
                        return Err(Error::DecodeError("nonfinite audio sample"));
                    }
                    *frame = [input[0], input[channels - 1]];
                }
                written += available;
                self.consumed_samples += used;
            }
            if written == output.len() || !self.decode_packet()? {
                break;
            }
        }
        Ok(written)
    }

    fn decode_packet(&mut self) -> Result<bool, Error> {
        if self.ended {
            return Ok(false);
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(Error::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    if self
                        .info
                        .frames
                        .is_some_and(|frames| self.decoded_frames < frames)
                    {
                        return Err(Error::IoError(error));
                    }
                    self.ended = true;
                    return Ok(false);
                }
                Err(error) => return Err(error),
            };
            if packet.track_id() != self.track_id {
                continue;
            }

            let decoded = self.decoder.decode(&packet)?;
            let spec = *decoded.spec();
            if spec.rate != self.info.sample_rate || spec.channels != self.info.channels {
                return Err(Error::Unsupported("source audio format changed midstream"));
            }
            let capacity = decoded.capacity();
            let samples = capacity * spec.channels.count();
            if self
                .scratch
                .as_ref()
                .is_none_or(|buffer| buffer.capacity() < samples)
            {
                self.scratch = Some(SampleBuffer::new(capacity as u64, spec));
            }
            if let Some(scratch) = self.scratch.as_mut() {
                scratch.copy_interleaved_ref(decoded);
                self.decoded_frames += (scratch.len() / spec.channels.count()) as u64;
            }
            self.consumed_samples = 0;
            return Ok(true);
        }
    }
}

fn is_pcm(codec: symphonia::core::codecs::CodecType) -> bool {
    use symphonia::core::codecs::*;
    const PCM: &[CodecType] = &[
        CODEC_TYPE_PCM_S32LE,
        CODEC_TYPE_PCM_S32BE,
        CODEC_TYPE_PCM_S24LE,
        CODEC_TYPE_PCM_S24BE,
        CODEC_TYPE_PCM_S16LE,
        CODEC_TYPE_PCM_S16BE,
        CODEC_TYPE_PCM_S8,
        CODEC_TYPE_PCM_U32LE,
        CODEC_TYPE_PCM_U32BE,
        CODEC_TYPE_PCM_U24LE,
        CODEC_TYPE_PCM_U24BE,
        CODEC_TYPE_PCM_U16LE,
        CODEC_TYPE_PCM_U16BE,
        CODEC_TYPE_PCM_U8,
        CODEC_TYPE_PCM_F32LE,
        CODEC_TYPE_PCM_F32BE,
        CODEC_TYPE_PCM_F64LE,
        CODEC_TYPE_PCM_F64BE,
        CODEC_TYPE_PCM_ALAW,
        CODEC_TYPE_PCM_MULAW,
    ];
    PCM.contains(&codec)
}
