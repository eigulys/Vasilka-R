use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, params};
use tempfile::NamedTempFile;

use crate::{
    Catalog, Result, invalid,
    paths::{self, Stamp},
};

pub const FORMAT: u32 = 1;
const BASE: u64 = 256;
const FIXED_HEADER: u64 = 56;
const MAX_LEVELS: usize = 32;
const MAX_TILE_BINS: u64 = 8192;
pub const CHECKSUM: crc::Crc<u64> = crc::Crc::<u64>::new(&crc::CRC_64_ECMA_182);
type SourceRecord = (i64, Vec<u8>, Option<i64>, Option<i64>, Option<Vec<u8>>);

#[derive(Debug, serde::Serialize)]
pub struct PeakTile {
    pub frames: u64,
    pub rate: u32,
    pub channels: usize,
    pub frames_per_bin: u64,
    pub first_bin: u64,
    pub bins: Vec<Vec<[f32; 2]>>,
}

pub struct Artifact {
    pub file: String,
    pub size: u64,
    pub checksum: String,
    pub frames: u64,
}

struct Level {
    output: BufWriter<NamedTempFile>,
    range: Vec<[f32; 2]>,
    pending: u64,
    bins: u64,
}

impl Level {
    fn new(cache: &Path, channels: usize) -> io::Result<Self> {
        Ok(Self {
            output: BufWriter::with_capacity(16 * 1024, NamedTempFile::new_in(cache)?),
            range: vec![[f32::INFINITY, f32::NEG_INFINITY]; channels],
            pending: 0,
            bins: 0,
        })
    }

    fn flush_bin(&mut self) -> io::Result<()> {
        for pair in &self.range {
            for value in pair {
                self.output.write_all(&value.to_le_bytes())?;
            }
        }
        self.pending = 0;
        self.bins += 1;
        self.range.fill([f32::INFINITY, f32::NEG_INFINITY]);
        Ok(())
    }
}

pub struct Builder {
    cache: PathBuf,
    levels: Vec<Level>,
    frames: u64,
    channels: usize,
    rate: u32,
    max_bytes: u64,
}

impl Builder {
    pub fn new(cache: &Path, rate: u32, channels: usize, max_bytes: u64) -> io::Result<Self> {
        Ok(Self {
            cache: cache.into(),
            levels: vec![Level::new(cache, channels)?],
            frames: 0,
            rate,
            channels,
            max_bytes,
        })
    }

    pub fn push(&mut self, pcm: &[f32]) -> io::Result<()> {
        let next = self.frames + (pcm.len() / self.channels) as u64;
        if next.div_ceil(BASE) * self.channels as u64 * 8 > self.max_bytes {
            return Err(io::Error::other(
                "waveform exceeds the configured peak cache budget",
            ));
        }
        let level = &mut self.levels[0];
        for frame in pcm.chunks_exact(self.channels) {
            for (range, &sample) in level.range.iter_mut().zip(frame) {
                range[0] = range[0].min(sample);
                range[1] = range[1].max(sample);
            }
            level.pending += 1;
            if level.pending == BASE {
                level.flush_bin()?;
            }
        }
        self.frames += (pcm.len() / self.channels) as u64;
        Ok(())
    }

    pub fn finish(mut self, asset: i64, generation: i64) -> Result<Artifact> {
        if self.frames == 0 {
            return Err(invalid("audio contains no frames"));
        }
        let first = &mut self.levels[0];
        if first.pending > 0 {
            first.flush_bin()?;
        }
        let stride = (self.channels * 8) as u64;
        while self.levels.last().expect("base level").bins > 1 {
            let previous = self.levels.last_mut().expect("base level");
            previous.output.flush()?;
            let mut reader = BufReader::new(previous.output.get_ref().reopen()?);
            let mut next = Level::new(&self.cache, self.channels)?;
            let mut buffer = vec![0; stride as usize];
            for index in 0..previous.bins {
                reader.read_exact(&mut buffer)?;
                for (range, pair) in next.range.iter_mut().zip(buffer.as_chunks::<8>().0) {
                    range[0] = range[0].min(f32::from_le_bytes(pair[..4].try_into()?));
                    range[1] = range[1].max(f32::from_le_bytes(pair[4..].try_into()?));
                }
                next.pending += 1;
                if next.pending == 4 || index + 1 == previous.bins {
                    next.flush_bin()?;
                }
            }
            self.levels.push(next);
        }
        let count = self.levels.len() as u64;
        let mut offset = FIXED_HEADER + count * 16;
        let mut header = Vec::new();
        header.extend(b"VPK1");
        header.extend(FORMAT.to_le_bytes());
        header.extend(0x04030201_u32.to_le_bytes());
        header.extend(asset.to_le_bytes());
        header.extend(generation.to_le_bytes());
        header.extend(self.rate.to_le_bytes());
        header.extend((self.channels as u32).to_le_bytes());
        header.extend(self.frames.to_le_bytes());
        header.extend((BASE as u32).to_le_bytes());
        header.extend((count as u32).to_le_bytes());
        header.extend(1_u32.to_le_bytes()); // Native PCM timeline fingerprint version.
        for level in &self.levels {
            header.extend(offset.to_le_bytes());
            header.extend(level.bins.to_le_bytes());
            offset += level.bins * stride;
        }
        if offset + 8 > self.max_bytes {
            return Err(invalid("waveform exceeds the configured peak cache budget"));
        }
        let mut file = tempfile::Builder::new()
            .prefix("build-")
            .tempfile_in(&self.cache)?;
        file.write_all(&header)?;
        let mut digest = CHECKSUM.digest();
        digest.update(&header);
        let mut buffer = [0; 65536];
        for level in &mut self.levels {
            level.output.flush()?;
            let mut part = level.output.get_ref().reopen()?;
            loop {
                let bytes = part.read(&mut buffer)?;
                if bytes == 0 {
                    break;
                }
                digest.update(&buffer[..bytes]);
                file.write_all(&buffer[..bytes])?;
            }
        }
        let checksum = digest.finalize();
        file.write_all(&checksum.to_le_bytes())?;
        file.as_file().sync_all()?;
        let name = format!(
            "peak-{asset}-{generation}-{}.vpk",
            file.path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        );
        let artifact = Artifact {
            file: name,
            size: offset + 8,
            checksum: format!("{checksum:016x}"),
            frames: self.frames,
        };
        let mut verification = file.reopen()?;
        read_header(&mut verification, &artifact, asset, generation, true)?;
        file.persist_noclobber(self.cache.join(&artifact.file))?;
        Ok(artifact)
    }
}

struct Header {
    rate: u32,
    channels: usize,
    frames: u64,
    levels: Vec<(u64, u64)>,
}

fn read_header(
    file: &mut File,
    artifact: &Artifact,
    asset: i64,
    generation: i64,
    full: bool,
) -> Result<Header> {
    let mut fixed = [0; FIXED_HEADER as usize];
    file.read_exact(&mut fixed)?;
    let word = |at| u32::from_le_bytes(fixed[at..at + 4].try_into().expect("VPK1 header"));
    let wide = |at| u64::from_le_bytes(fixed[at..at + 8].try_into().expect("VPK1 header"));
    let levels = word(48) as usize;
    let channels = word(32) as usize;
    let frames = wide(36);
    if &fixed[..4] != b"VPK1"
        || word(4) != FORMAT
        || word(8) != 0x04030201
        || wide(12) != asset as u64
        || wide(20) != generation as u64
        || word(28) == 0
        || !(1..=64).contains(&channels)
        || frames == 0
        || frames != artifact.frames
        || word(44) != BASE as u32
        || word(52) != 1
        || !(1..=MAX_LEVELS).contains(&levels)
        || file.metadata()?.len() != artifact.size
    {
        return Err(invalid("invalid waveform header"));
    }
    let mut table = Vec::with_capacity(levels);
    let mut digest = CHECKSUM.digest();
    digest.update(&fixed);
    let mut offset = FIXED_HEADER + levels as u64 * 16;
    let mut bins = frames.div_ceil(BASE);
    for level in 0..levels {
        let mut entry = [0; 16];
        file.read_exact(&mut entry)?;
        digest.update(&entry);
        if u64::from_le_bytes(entry[..8].try_into()?) != offset
            || u64::from_le_bytes(entry[8..].try_into()?) != bins
            || (bins == 1) != (level + 1 == levels)
        {
            return Err(invalid("invalid waveform level table"));
        }
        table.push((offset, bins));
        offset = offset
            .checked_add(bins * channels as u64 * 8)
            .ok_or_else(|| invalid("invalid peak size"))?;
        bins = bins.div_ceil(4);
    }
    if offset + 8 != artifact.size {
        return Err(invalid("invalid waveform size"));
    }
    if full {
        let mut input = file.take(offset - (FIXED_HEADER + levels as u64 * 16));
        let mut bytes = [0; 65536];
        loop {
            let count = input.read(&mut bytes)?;
            if count == 0 {
                break;
            }
            digest.update(&bytes[..count]);
        }
        if format!("{:016x}", digest.finalize()) != artifact.checksum {
            return Err(invalid("waveform payload checksum mismatch"));
        }
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut footer = [0; 8];
    file.read_exact(&mut footer)?;
    if format!("{:016x}", u64::from_le_bytes(footer)) != artifact.checksum {
        return Err(invalid("waveform footer checksum mismatch"));
    }
    Ok(Header {
        rate: word(28),
        channels,
        frames,
        levels: table,
    })
}

impl Catalog {
    pub fn peak_tile(&self, id: i64, level: usize, first: u64, bins: u64) -> Result<PeakTile> {
        self.peak_tile_cancellable(id, level, first, bins, &|| false)
    }

    pub fn peak_tile_cancellable(
        &self,
        id: i64,
        level: usize,
        first: u64,
        bins: u64,
        stop: &dyn Fn() -> bool,
    ) -> Result<PeakTile> {
        match self.read_peak(id, level, first, bins) {
            Ok(tile) => Ok(tile),
            Err(error) if error.to_string() == "waveform level out of range" => Err(error),
            Err(_) => {
                self.rebuild_peaks(id, 2 * 1024 * 1024 * 1024, stop)?;
                self.read_peak(id, level, first, bins)
            }
        }
    }

    fn read_peak(&self, id: i64, level: usize, first: u64, bins: u64) -> Result<PeakTile> {
        let db = self.reader()?;
        let (generation, artifact) = db.query_row(
            "SELECT p.generation,p.file,p.size,p.checksum,p.frames FROM peak_artifacts p JOIN assets a
             ON a.id=p.asset_id AND a.generation=p.generation WHERE a.id=?1 AND p.format=?2",
            params![id, FORMAT], |r| Ok((r.get(0)?, Artifact { file:r.get(1)?,size:r.get(2)?,checksum:r.get(3)?,frames:r.get(4)? })),
        ).optional()?.ok_or_else(|| invalid("waveform unavailable; run index to generate it"))?;
        let path = self.cache.join(&artifact.file);
        let mut file = File::open(&path)?;
        let metadata = file.metadata()?;
        let known = crate::peaks::validated(&path, &metadata, false);
        let header = read_header(&mut file, &artifact, id, generation, !known)?;
        if !known {
            crate::peaks::validated(&path, &metadata, true);
        }
        let (offset, available) = *header
            .levels
            .get(level)
            .ok_or_else(|| invalid("waveform level out of range"))?;
        let bins = bins.min(MAX_TILE_BINS).min(available.saturating_sub(first));
        let mut result = Vec::with_capacity(bins as usize);
        if bins > 0 {
            file.seek(SeekFrom::Start(offset + first * header.channels as u64 * 8))?;
            let mut file = BufReader::new(file);
            for _ in 0..bins {
                let mut frame = Vec::with_capacity(header.channels);
                for _ in 0..header.channels {
                    let mut pair = [0; 8];
                    file.read_exact(&mut pair)?;
                    frame.push([
                        f32::from_le_bytes(pair[..4].try_into()?),
                        f32::from_le_bytes(pair[4..].try_into()?),
                    ]);
                }
                result.push(frame);
            }
        }
        Ok(PeakTile {
            frames: header.frames,
            rate: header.rate,
            channels: header.channels,
            frames_per_bin: BASE * 4_u64.pow(level as u32),
            first_bin: first,
            bins: result,
        })
    }

    pub fn rebuild_peaks(&self, id: i64, cap: u64, stop: &dyn Fn() -> bool) -> Result<()> {
        let (generation,path,size,mtime,identity): SourceRecord =
            self.reader()?.query_row("SELECT generation,path,size,mtime_ns,file_identity FROM assets WHERE id=?1 AND missing=0",
                [id],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
        let path = paths::decode(&path);
        let stamp = Stamp::read(&path)?;
        if Some(stamp.size) != size
            || Some(stamp.mtime) != mtime
            || (identity.is_some() && identity != stamp.identity)
        {
            return Err(invalid("waveform source changed; refresh the library"));
        }
        fs::create_dir_all(&self.cache)?;
        let mut source = vasilka_media::PcmSource::open(&path)?;
        let info = source.info();
        let channels = info.channels.count();
        // Decode without a writer lease. A private staging directory keeps
        // intermediate files out of a concurrent cache cleanup.
        let staging = tempfile::Builder::new()
            .prefix("wave-")
            .tempdir_in(&self.cache)?;
        let mut builder = Builder::new(staging.path(), info.sample_rate, channels, cap)?;
        let mut buffer = vec![0.0; 4096 * channels];
        loop {
            if stop() {
                return Err(invalid("waveform cancelled"));
            }
            let frames = source.read_interleaved(&mut buffer)?;
            if frames == 0 {
                break;
            }
            builder.push(&buffer[..frames * channels])?;
        }
        let artifact = builder.finish(id, generation)?;
        if stop() {
            return Err(invalid("waveform cancelled"));
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let current:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM assets WHERE id=?1 AND generation=?2 AND path=?3 AND missing=0)",
            params![id,generation,paths::encode(&path)], |r|r.get(0))?;
        if !current || Stamp::read(&path).ok().as_ref() != Some(&stamp) {
            return Err(invalid("waveform source changed during decode"));
        }
        let replaced: Option<String> = tx
            .query_row(
                "SELECT file FROM peak_artifacts WHERE asset_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        crate::atomic_file::rename_new(
            &staging.path().join(&artifact.file),
            &self.cache.join(&artifact.file),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO peak_artifacts VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id,
                generation,
                FORMAT,
                artifact.file,
                artifact.size,
                artifact.checksum,
                artifact.frames,
                crate::now()
            ],
        )?;
        tx.commit()?;
        // Avoid walking the entire cache on every missing tile. A full
        // eviction pass is only necessary when publishing exceeds the cap.
        if let Some(old) = replaced
            && old.starts_with(&format!("peak-{id}-"))
            && old.ends_with(".vpk")
            && Path::new(&old).components().count() == 1
        {
            let _ = fs::remove_file(self.cache.join(old));
        }
        let bytes: u64 = writer.db.query_row(
            "SELECT coalesce(sum(size),0) FROM peak_artifacts",
            [],
            |r| r.get(0),
        )?;
        if bytes > cap {
            self.cleanup_peaks(&mut writer.db, cap)?;
        }
        Ok(())
    }

    pub(crate) fn cleanup_peaks(&self, db: &mut rusqlite::Connection, cap: u64) -> Result<u64> {
        let mut list = {
            let mut stmt = db.prepare(
                "SELECT p.file,p.size FROM peak_artifacts p JOIN assets a ON a.id=p.asset_id
                ORDER BY (a.generation=p.generation) DESC, p.created DESC, p.asset_id DESC",
            )?;
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut retained = std::collections::HashSet::new();
        let mut bytes = 0;
        let tx = db.transaction()?;
        for (name, size) in list.drain(..) {
            if bytes + size <= cap
                && self
                    .cache
                    .join(&name)
                    .metadata()
                    .is_ok_and(|m| m.len() == size)
            {
                retained.insert(name);
                bytes += size;
            } else {
                tx.execute("DELETE FROM peak_artifacts WHERE file=?1", [name])?;
            }
        }
        tx.commit()?;
        for item in fs::read_dir(&self.cache)? {
            let item = item?;
            let name = item.file_name();
            let name = name.to_string_lossy();
            if !retained.contains(name.as_ref())
                && (name.starts_with("peak-")
                    || name.starts_with("build-")
                    || name.starts_with(".tmp"))
                && item.file_type()?.is_file()
            {
                let _ = fs::remove_file(item.path());
            }
        }
        Ok(bytes)
    }
}

fn validated(path: &Path, metadata: &fs::Metadata, remember: bool) -> bool {
    use std::{
        collections::VecDeque,
        sync::{Mutex, OnceLock},
        time::SystemTime,
    };
    type Entry = (PathBuf, u64, SystemTime);
    static VALIDATED: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let Ok(mut entries) = VALIDATED.get_or_init(|| Mutex::new(VecDeque::new())).lock() else {
        return false;
    };
    let existing = entries
        .iter()
        .position(|(key, size, time)| key == path && *size == metadata.len() && *time == modified);
    if let Some(position) = existing {
        let entry = entries.remove(position).expect("cache position");
        entries.push_front(entry);
        return true;
    }
    if remember {
        entries.push_front((path.into(), metadata.len(), modified));
        entries.truncate(128);
    }
    false
}
