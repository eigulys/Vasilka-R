use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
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

/// Identify a WAV with no audio payload without decoding or reading its data.
/// Other container signatures and ambiguous chunk layouts go to the decoder.
pub fn wave_has_no_audio(path: &Path) -> io::Result<bool> {
    let source = File::open(path)?;
    let length = source.metadata()?.len();
    let mut file = BufReader::new(source);
    let mut header = [0; 12];
    if length < header.len() as u64 {
        return Ok(true);
    }
    file.read_exact(&mut header)?;
    let big_endian = &header[..4] == b"RIFX";
    let large = &header[..4] == b"RF64" || &header[..4] == b"BW64";
    if &header[8..] != b"WAVE" || !(big_endian || large || &header[..4] == b"RIFF") {
        return Ok(false);
    }
    let size = |bytes: [u8; 4]| {
        if big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        }
    };
    let declared_end = u64::from(size(header[4..8].try_into().unwrap())) + 8;
    let end = if large || declared_end <= 12 {
        length
    } else {
        length.min(declared_end)
    };
    let mut large_data_size = None;
    while file.stream_position()? + 8 <= end {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let mut length = u64::from(size(chunk[4..].try_into().unwrap()));
        let start = file.stream_position()?;
        match &chunk[..4] {
            b"ds64" if large && length >= 16 && end - start >= 16 => {
                let mut sizes = [0; 16];
                file.read_exact(&mut sizes)?;
                large_data_size = Some(u64::from_le_bytes(sizes[8..].try_into().unwrap()));
            }
            b"data" => {
                if large && length == u64::from(u32::MAX) {
                    length = large_data_size.unwrap_or(length);
                }
                if start == end || length != 0 {
                    return Ok(start == end);
                }
            }
            b"LIST" if length >= 4 && end - start >= 4 => {
                let mut kind = [0; 4];
                file.read_exact(&mut kind)?;
                if &kind == b"wavl" {
                    return Ok(false);
                }
            }
            _ => {}
        }
        if length > end - start {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(start + length + length % 2))?;
    }
    Ok(true)
}

/// Read the Broadcast WAV origination date or the RIFF INFO creation date.
pub fn wave_creation_year(path: &Path) -> Option<u16> {
    let mut file = File::open(path).ok()?;
    let mut header = [0; 12];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return None;
    }
    let end = file
        .metadata()
        .ok()?
        .len()
        .min(u64::from(word(&header, 4)) + 8);
    let mut info_year = None;
    while file.stream_position().ok()? + 8 <= end {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk).ok()?;
        let length = u64::from(word(&chunk, 4));
        let start = file.stream_position().ok()?;
        if length > end - start {
            break;
        }
        match &chunk[..4] {
            b"bext" if length >= 330 => {
                file.seek_relative(320).ok()?;
                let mut date = [0; 10];
                file.read_exact(&mut date).ok()?;
                if let Some(year) = date_year(&date) {
                    return Some(year);
                }
            }
            b"LIST" if (12..=1_048_576).contains(&length) && info_year.is_none() => {
                let mut kind = [0; 4];
                file.read_exact(&mut kind).ok()?;
                if &kind == b"INFO" {
                    while file.stream_position().ok()? + 8 <= start + length {
                        file.read_exact(&mut chunk).ok()?;
                        let size = u64::from(word(&chunk, 4));
                        let field = file.stream_position().ok()?;
                        if size > start + length - field {
                            break;
                        }
                        if &chunk[..4] == b"ICRD" && size >= 4 {
                            let mut date = [0; 10];
                            file.read_exact(&mut date[..size.min(10) as usize]).ok()?;
                            info_year = date_year(&date);
                            break;
                        }
                        file.seek(SeekFrom::Start(field + size + size % 2)).ok()?;
                    }
                }
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(start + length + length % 2))
            .ok()?;
    }
    info_year
}

fn date_year(date: &[u8]) -> Option<u16> {
    let year = std::str::from_utf8(date.get(..4)?)
        .ok()?
        .parse::<u16>()
        .ok()?;
    ((1000..=9999).contains(&year)
        && date
            .get(4)
            .is_none_or(|separator| matches!(separator, 0 | b'-' | b':' | b'/' | b' ')))
    .then_some(year)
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
                    header: None,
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

/// Some older editors pad a standard float fmt chunk to 20 bytes.
/// Present a standard header over the original audio payload.
pub(crate) fn padded_float_payload(path: &Path) -> io::Result<Option<RiffPayload>> {
    let mut file = File::open(path)?;
    let mut riff = [0; 12];
    file.read_exact(&mut riff)?;
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return Ok(None);
    }
    let end = file.metadata()?.len().min(u64::from(word(&riff, 4)) + 8);
    let mut format = None;
    while file.stream_position()? + 8 <= end {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let size = word(&chunk, 4);
        let start = file.stream_position()?;
        if u64::from(size) > end - start {
            return Ok(None);
        }
        match &chunk[..4] {
            b"fmt " => {
                let mut fmt = [0; 20];
                if size != 20 {
                    return Ok(None);
                }
                file.read_exact(&mut fmt)?;
                if fmt[..2] != [3, 0] || fmt[16..] != [0; 4] {
                    return Ok(None);
                }
                format = Some(fmt);
            }
            b"data" => {
                let Some(fmt) = format else { return Ok(None) };
                let Some(riff_size) = size.checked_add(36) else {
                    return Ok(None);
                };
                let mut header = [0; 44];
                header[..12].copy_from_slice(&riff);
                header[4..8].copy_from_slice(&riff_size.to_le_bytes());
                header[12..16].copy_from_slice(b"fmt ");
                header[16..20].copy_from_slice(&16_u32.to_le_bytes());
                header[20..36].copy_from_slice(&fmt[..16]);
                header[36..40].copy_from_slice(b"data");
                header[40..44].copy_from_slice(&size.to_le_bytes());
                return Ok(Some(RiffPayload {
                    file,
                    header: Some(header),
                    start,
                    size: u64::from(size) + header.len() as u64,
                    position: 0,
                }));
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(
            start + u64::from(size) + u64::from(size % 2),
        ))?;
    }
    Ok(None)
}

pub(crate) struct RiffPayload {
    file: File,
    header: Option<[u8; 44]>,
    start: u64,
    size: u64,
    position: u64,
}

impl Read for RiffPayload {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some(header) = &self.header
            && self.position < header.len() as u64
        {
            let start = self.position as usize;
            let count = buffer.len().min(header.len() - start);
            buffer[..count].copy_from_slice(&header[start..start + count]);
            self.position += count as u64;
            return Ok(count);
        }
        let limit = (self.size - self.position).min(buffer.len() as u64) as usize;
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
        let header_len = self.header.as_ref().map_or(0, |header| header.len() as u64);
        self.file.seek(SeekFrom::Start(
            self.start + target.saturating_sub(header_len),
        ))?;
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
