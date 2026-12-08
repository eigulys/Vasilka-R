use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

use symphonia::core::io::MediaSource;

/// Symphonia 0.5.5 consumes the SSND offset and block-size words but
/// includes those eight bytes in the decoded payload size. Present the
/// corrected length in memory and leave the source file untouched.
pub(crate) fn source(mut file: File) -> io::Result<Box<dyn MediaSource>> {
    let mut header = [0; 12];
    let is_aiff = file.read(&mut header)? == 12
        && &header[..4] == b"FORM"
        && matches!(&header[8..], b"AIFF" | b"AIFC");
    if is_aiff {
        let length = file.metadata()?.len();
        let limit = (u64::from(u32::from_be_bytes(
            header[4..8].try_into().expect("FORM length"),
        )) + 8)
            .min(length);
        while file.stream_position()? + 8 <= limit {
            let position = file.stream_position()?;
            let mut chunk = [0; 8];
            file.read_exact(&mut chunk)?;
            let size = u32::from_be_bytes(chunk[4..].try_into().expect("AIFF chunk length"));
            if u64::from(size) > limit - position - 8 {
                return Err(io::Error::other("truncated AIFF chunk"));
            }
            if &chunk[..4] == b"SSND" {
                if size < 8 {
                    return Err(io::Error::other("invalid AIFF sound chunk"));
                }
                file.rewind()?;
                return Ok(Box::new(AdjustedLength {
                    file,
                    position: 0,
                    patch: position + 4,
                    bytes: (size - 8).to_be_bytes(),
                    length,
                }));
            }
            file.seek(SeekFrom::Start(
                position + 8 + u64::from(size) + u64::from(size % 2),
            ))?;
        }
    }
    file.rewind()?;
    Ok(Box::new(file))
}

struct AdjustedLength {
    file: File,
    position: u64,
    patch: u64,
    bytes: [u8; 4],
    length: u64,
}

impl Read for AdjustedLength {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read(buffer)?;
        let start = self.position.max(self.patch);
        let end = (self.position + count as u64).min(self.patch + 4);
        if start < end {
            let output = (start - self.position) as usize..(end - self.position) as usize;
            let patch = (start - self.patch) as usize..(end - self.patch) as usize;
            buffer[output].copy_from_slice(&self.bytes[patch]);
        }
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for AdjustedLength {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(to)?;
        Ok(self.position)
    }
}

impl MediaSource for AdjustedLength {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}
