use std::{
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
};

use serde_json::Value;
use symphonia::core::{audio::Channels, errors::Error};

use crate::{MediaInfo, StereoFrame};

const FORMATS: &str = "wav,aiff,flac,ogg,mp3,aac,au,caf,mov,asf,matroska,webm";

pub struct Source {
    pub info: MediaInfo,
    pub codec: String,
    path: PathBuf,
    child: Option<Child>,
    output: Option<ChildStdout>,
    bytes: Vec<u8>,
    stereo: Vec<f32>,
    ended: bool,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let path = path.canonicalize()?;
        let result = command("VASILKA_FFPROBE", "ffprobe")
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file,pipe",
                "-format_whitelist",
                FORMATS,
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=sample_rate,channels,codec_name,bits_per_raw_sample,channel_layout",
                "-of",
                "json",
            ])
            .arg(&path)
            .stdin(Stdio::null())
            .output()?;
        if !result.status.success() {
            return Err(io::Error::other(format!(
                "ffprobe: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            ))
            .into());
        }
        let data: Value = serde_json::from_slice(&result.stdout).map_err(io::Error::other)?;
        let item = &data["streams"][0];
        let number = |name| {
            item[name]
                .as_str()
                .and_then(|v| v.parse::<u32>().ok())
                .or_else(|| item[name].as_u64().and_then(|v| u32::try_from(v).ok()))
        };
        let channels = number("channels")
            .filter(|v| (1..=24).contains(v))
            .ok_or(Error::Unsupported("unknown FFmpeg channel count"))?;
        let sample_rate = number("sample_rate")
            .filter(|v| *v > 0)
            .ok_or(Error::DecodeError("unknown FFmpeg sample rate"))?;
        let layout = match item["channel_layout"].as_str() {
            Some("mono") => Channels::FRONT_CENTRE,
            Some("stereo") => Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
            Some("5.1(side)") => {
                Channels::FRONT_LEFT
                    | Channels::FRONT_RIGHT
                    | Channels::FRONT_CENTRE
                    | Channels::LFE1
                    | Channels::SIDE_LEFT
                    | Channels::SIDE_RIGHT
            }
            Some("5.1") => {
                Channels::FRONT_LEFT
                    | Channels::FRONT_RIGHT
                    | Channels::FRONT_CENTRE
                    | Channels::LFE1
                    | Channels::REAR_LEFT
                    | Channels::REAR_RIGHT
            }
            _ => Channels::from_bits_truncate((1u32 << channels) - 1),
        };
        if layout.count() != channels as usize {
            return Err(Error::Unsupported("unsupported FFmpeg channel layout"));
        }
        Ok(Self {
            info: MediaInfo {
                sample_rate,
                channels: layout,
                bits_per_sample: number("bits_per_raw_sample").filter(|v| *v > 0),
                frames: None,
            },
            codec: item["codec_name"]
                .as_str()
                .unwrap_or("ffmpeg-unknown")
                .to_owned(),
            path,
            child: None,
            output: None,
            bytes: Vec::new(),
            stereo: Vec::new(),
            ended: false,
        })
    }

    pub fn read(&mut self, output: &mut [f32]) -> Result<usize, Error> {
        let channels = self.info.channels.count();
        if !output.len().is_multiple_of(channels) {
            return Err(Error::DecodeError("unaligned PCM output buffer"));
        }
        if self.ended || output.is_empty() {
            return Ok(0);
        }
        if self.child.is_none() {
            let mut child = command("VASILKA_FFMPEG", "ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-xerror",
                    "-protocol_whitelist",
                    "file,pipe",
                    "-format_whitelist",
                    FORMATS,
                    "-i",
                ])
                .arg(&self.path)
                .args([
                    "-map",
                    "0:a:0",
                    "-f",
                    "f32le",
                    "-acodec",
                    "pcm_f32le",
                    "-threads",
                    "1",
                    "pipe:1",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            self.output = child.stdout.take();
            self.child = Some(child);
        }
        self.bytes.resize(output.len() * 4, 0);
        let pcm = self.output.as_mut().expect("FFmpeg stdout");
        let mut read = 0;
        while read < self.bytes.len() {
            let count = pcm.read(&mut self.bytes[read..])?;
            if count == 0 {
                let status = self.child.as_mut().expect("FFmpeg child").wait()?;
                self.ended = true;
                if !status.success() {
                    return Err(Error::DecodeError("FFmpeg decoder reported an error"));
                }
                break;
            }
            read += count;
        }
        if !read.is_multiple_of(4 * channels) {
            return Err(Error::DecodeError("partial FFmpeg frame"));
        }
        for (frame, bytes) in output.iter_mut().zip(self.bytes[..read].as_chunks::<4>().0) {
            *frame = f32::from_le_bytes(*bytes);
            if !frame.is_finite() {
                return Err(Error::DecodeError("nonfinite audio sample"));
            }
        }
        Ok(read / (4 * channels))
    }

    pub fn read_stereo(&mut self, output: &mut [StereoFrame]) -> Result<usize, Error> {
        let channels = self.info.channels.count();
        let mut scratch = std::mem::take(&mut self.stereo);
        scratch.resize(output.len() * channels, 0.0);
        let read = self.read(&mut scratch)?;
        for (output, frame) in output
            .iter_mut()
            .zip(scratch.chunks_exact(channels))
            .take(read)
        {
            *output = [frame[0], frame[channels - 1]];
        }
        self.stereo = scratch;
        Ok(read)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            if !self.ended {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

pub fn ffmpeg_program(variable: &str, fallback: &str) -> OsString {
    std::env::var_os(variable)
        .or_else(|| {
            let exe = std::env::current_exe().ok()?;
            let file = exe.parent()?.join("runtime").join(fallback);
            let file = if cfg!(windows) {
                file.with_extension("exe")
            } else {
                file
            };
            file.is_file().then(|| file.into_os_string())
        })
        .unwrap_or_else(|| OsString::from(fallback))
}

fn command(variable: &str, fallback: &str) -> Command {
    let program = ffmpeg_program(variable, fallback);
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}
