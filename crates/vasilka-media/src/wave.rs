use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Clone, Debug)]
pub struct Cue {
    pub id: u32,
    pub frame: u64,
    pub label: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct WaveMarkers {
    pub forward_loop: Option<(u64, u64)>,
    pub unity_midi: Option<u32>,
    pub cues: Vec<Cue>,
}

pub fn wave_markers(path: &Path) -> io::Result<WaveMarkers> {
    let mut file = File::open(path)?;
    let mut header = [0; 12];
    if file.read(&mut header)? != header.len() || &header[..4] != b"RIFF" || &header[8..] != b"WAVE"
    {
        return Ok(WaveMarkers::default());
    }
    let end = file.metadata()?.len().min(u64::from(word(&header, 4)) + 8);
    let mut markers = WaveMarkers::default();
    let mut labels = std::collections::BTreeMap::new();
    while file.stream_position()? + 8 <= end {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let length = u64::from(word(&chunk, 4));
        let pos = file.stream_position()?;
        if pos + length > end {
            return Err(io::Error::other("truncated RIFF chunk"));
        }
        if matches!(&chunk[..4], b"smpl" | b"cue " | b"LIST") && length <= 1024 * 1024 {
            let mut data = vec![0; length as usize];
            file.read_exact(&mut data)?;
            match &chunk[..4] {
                b"smpl" if data.len() >= 36 => {
                    let midi = word(&data, 12);
                    if markers.unity_midi.is_none() {
                        markers.unity_midi = (midi <= 127).then_some(midi);
                    }
                    if markers.forward_loop.is_none() {
                        markers.forward_loop = data[36..]
                            .as_chunks::<24>()
                            .0
                            .iter()
                            .take(word(&data, 28) as usize)
                            .filter(|&item| word(item, 4) == 0 && word(item, 8) <= word(item, 12))
                            .map(|item| (u64::from(word(item, 8)), u64::from(word(item, 12)) + 1))
                            .next();
                    }
                }
                b"cue " if data.len() >= 4 => {
                    markers.cues.extend(
                        data[4..]
                            .as_chunks::<24>()
                            .0
                            .iter()
                            .take(word(&data, 0) as usize)
                            .filter(|item| &item[8..12] == b"data")
                            .map(|item| Cue {
                                id: word(item, 0),
                                frame: u64::from(word(item, 20)),
                                label: None,
                            }),
                    );
                }
                b"LIST" if data.starts_with(b"adtl") => {
                    let mut rest = &data[4..];
                    while rest.len() >= 8 {
                        let size = word(rest, 4) as usize;
                        if size > rest.len() - 8 {
                            break;
                        }
                        if &rest[..4] == b"labl" && size >= 4 {
                            let text = &rest[12..8 + size];
                            let text = text.split(|&byte| byte == 0).next().unwrap_or_default();
                            let name = std::str::from_utf8(text).map_or_else(
                                |_| {
                                    encoding_rs::WINDOWS_1252
                                        .decode_without_bom_handling(text)
                                        .0
                                        .into_owned()
                                },
                                str::to_owned,
                            );
                            labels.insert(word(rest, 8), name);
                        }
                        rest = rest.get(8 + size + size % 2..).unwrap_or_default();
                    }
                }
                _ => {}
            }
        }
        file.seek(SeekFrom::Start(pos + length + length % 2))?;
    }
    for (index, cue) in markers.cues.iter_mut().enumerate() {
        cue.label = Some(
            labels
                .get(&cue.id)
                .filter(|label| !label.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Take {}", index + 1)),
        );
    }
    Ok(markers)
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        data[offset..offset + 4]
            .try_into()
            .expect("checked chunk size"),
    )
}

/// Some older sample packs put a complete Ogg stream in RIFF's data chunk.
/// Expose only that chunk to the Ogg demuxer without copying the payload.
pub(crate) fn vorbis_payload(path: &Path) -> io::Result<Option<RiffPayload>> {
    let mut file = File::open(path)?;
    let mut header = [0; 12];
    if file.read(&mut header)? != header.len() || &header[..4] != b"RIFF" || &header[8..] != b"WAVE"
    {
        return Ok(None);
    }
    let end = file.metadata()?.len().min(u64::from(word(&header, 4)) + 8);
    let mut is_vorbis = false;
    while file.stream_position()? + 8 <= end {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let size = u64::from(word(&chunk, 4));
        let start = file.stream_position()?;
        if size > end - start {
            return Ok(None);
        }
        match &chunk[..4] {
            b"fmt " if size >= 2 => {
                let mut format = [0; 2];
                file.read_exact(&mut format)?;
                is_vorbis = matches!(u16::from_le_bytes(format),0x674f..=0x6751|0x676f..=0x6771);
                if !is_vorbis {
                    return Ok(None);
                }
            }
            b"data" if is_vorbis && size >= 4 => {
                let mut magic = [0; 4];
                file.read_exact(&mut magic)?;
                if &magic != b"OggS" {
                    return Ok(None);
                }
                file.seek(SeekFrom::Start(start))?;
                return Ok(Some(RiffPayload {
                    file,
                    start,
                    size,
                    position: 0,
                }));
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(start + size + size % 2))?;
    }
    Ok(None)
}

pub(crate) struct RiffPayload {
    file: File,
    start: u64,
    size: u64,
    position: u64,
}

impl Read for RiffPayload {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let limit = (self.size.saturating_sub(self.position)).min(buffer.len() as u64) as usize;
        let size = self.file.read(&mut buffer[..limit])?;
        self.position += size as u64;
        Ok(size)
    }
}

impl Seek for RiffPayload {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.size.checked_add_signed(delta),
        }
        .filter(|&position| position <= self.size)
        .ok_or_else(|| io::Error::other("seek outside RIFF audio payload"))?;
        self.file.seek(SeekFrom::Start(self.start + target))?;
        self.position = target;
        Ok(target)
    }
}

impl symphonia::core::io::MediaSource for RiffPayload {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.size)
    }
}
