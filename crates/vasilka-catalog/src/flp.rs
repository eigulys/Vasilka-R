use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{paths, tags::name_words, tempo};

#[derive(Default)]
pub(crate) struct Projects {
    directories: HashMap<PathBuf, Vec<Project>>,
}

pub(crate) enum Tempo {
    Project(f64),
    Candidates(Vec<f64>),
}

pub(crate) struct Association {
    pub tempo: Tempo,
    pub projects: Vec<FlProject>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlProject {
    pub name: String,
    pub tracks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlMetadata {
    pub projects: Vec<FlProject>,
    pub creation: Option<SampleCreation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleCreation {
    pub year: u16,
    pub source: CreationSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreationSource {
    AudioMetadata,
    FileCreation,
    FileModification,
}

impl Projects {
    pub fn associate(&mut self, sample: &Path, folder_bpm: Option<f64>) -> Option<Association> {
        let parent = sample.parent()?;
        let (directory, projects) = parent
            .ancestors()
            .find(|&dir| {
                let projects = self.directories.entry(dir.into()).or_insert_with(|| {
                    fs::read_dir(dir)
                        .into_iter()
                        .flatten()
                        .filter_map(std::result::Result::ok)
                        .filter(|entry| {
                            entry.file_type().is_ok_and(|kind| kind.is_file())
                                && entry
                                    .path()
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("flp"))
                        })
                        .filter_map(|entry| Project::read(&entry.path()))
                        .collect()
                });
                !projects.is_empty()
            })
            .map(|dir| (dir, &self.directories[dir]))?;
        let relative = sample.strip_prefix(directory).ok()?;
        let sample_path = PortablePath::new(&paths::display(sample));
        let sample_relative = PortablePath::new(&relative.to_string_lossy());
        let folders: Vec<_> = relative
            .parent()?
            .iter()
            .map(|part| project_words(&part.to_string_lossy()))
            .collect();
        let name = project_words(&sample.file_stem()?.to_string_lossy());
        let ranked: Vec<_> = projects
            .iter()
            .map(|project| {
                (
                    project.affinity(&sample_path, &sample_relative, &folders, &name),
                    project,
                )
            })
            .collect();
        let best = ranked.iter().map(|(rank, _)| *rank).max()?;
        let matching = || {
            ranked
                .iter()
                .filter(|(rank, _)| *rank == best)
                .map(|(_, project)| *project)
        };
        let candidates: BTreeSet<_> = matching().map(|project| project.bpm).collect();
        let bpm = |mills| f64::from(mills) / 1000.0;
        let tempo = if candidates.len() == 1 {
            Tempo::Project(bpm(*candidates.first()?))
        } else if let Some(hint) = folder_bpm
            && let Some(&value) = candidates
                .iter()
                .find(|&&value| (bpm(value) - hint).abs() < 0.001)
        {
            Tempo::Project(bpm(value))
        } else {
            Tempo::Candidates(candidates.into_iter().map(bpm).collect())
        };
        let mut names = BTreeMap::<String, BTreeSet<String>>::new();
        let same_family = projects
            .iter()
            .all(|project| project.family == projects[0].family);
        for project in matching().filter(|_| best.0 > 0 || same_family) {
            let title = project
                .title
                .as_ref()
                .or_else(|| {
                    projects
                        .iter()
                        .filter(|other| other.family == project.family)
                        .filter_map(|other| other.title.as_ref())
                        .min()
                })
                .unwrap_or(&project.fallback_title);
            let tracks = names.entry(title.clone()).or_default();
            for reference in project.samples.iter().filter(|reference| {
                reference
                    .path
                    .match_strength(&sample_path, &sample_relative)
                    .is_some()
            }) {
                tracks.extend(reference.tracks.iter().cloned());
            }
        }
        Some(Association {
            tempo,
            projects: names
                .into_iter()
                .map(|(name, tracks)| FlProject {
                    name,
                    tracks: tracks.into_iter().collect(),
                })
                .collect(),
        })
    }
}

fn project_words(text: &str) -> String {
    name_words(text).trim().to_owned()
}

struct Project {
    bpm: u32,
    name: String,
    family: String,
    fallback_title: String,
    title: Option<String>,
    data: Option<PortablePath>,
    samples: Vec<SampleReference>,
}

struct SampleReference {
    path: PortablePath,
    channel: Option<u16>,
    tracks: Vec<String>,
}

impl Project {
    fn read(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        let mut file = BufReader::new(file);
        let header = bytes::<22>(&mut file)?;
        if &header[..8] != b"FLhd\x06\0\0\0"
            || header[8..10] != [0, 0]
            || &header[14..18] != b"FLdt"
            || size != 22 + u64::from(u32::from_le_bytes(header[18..22].try_into().ok()?))
        {
            return None;
        }
        let stem = path.file_stem()?.to_string_lossy();
        let family = stem
            .split_once('_')
            .filter(|(_, suffix)| {
                let version = suffix.split('_').next().unwrap_or_default();
                !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit())
            })
            .map_or(stem.as_ref(), |(family, _)| family);
        let mut project = Self {
            bpm: 0,
            name: project_words(&stem),
            family: project_words(family),
            fallback_title: family.to_owned(),
            title: None,
            data: None,
            samples: Vec::new(),
        };
        let (mut modern, mut coarse, mut fine) = (None, None, None);
        let (mut channel, mut pattern) = (None, None);
        let mut patterns = HashMap::<u16, BTreeSet<u16>>::new();
        let mut playlists = vec![Playlist::default()];
        let mut version = [0; 3];
        let mut playlist_flags = None;
        let mut offset = 22;
        while offset < size {
            let [id] = bytes::<1>(&mut file)?;
            offset += 1;
            // FLP event framing and field IDs are documented by PyFLP.
            let length = match id {
                0..=63 => 1,
                64..=127 => 2,
                128..=191 => 4,
                _ => var_length(&mut file, &mut offset)?,
            };
            if length > size.saturating_sub(offset) {
                return None;
            }
            offset += length;
            match id {
                64 => channel = Some(u16::from_le_bytes(bytes(&mut file)?)),
                65 => pattern = Some(u16::from_le_bytes(bytes(&mut file)?)),
                66 => {
                    coarse.get_or_insert(u16::from_le_bytes(bytes(&mut file)?));
                }
                93 => {
                    fine.get_or_insert(u16::from_le_bytes(bytes(&mut file)?));
                }
                156 => {
                    modern.get_or_insert(u32::from_le_bytes(bytes(&mut file)?));
                }
                99 => {
                    let _ = bytes::<2>(&mut file)?;
                    if playlists.last().is_some_and(|playlist| {
                        !playlist.clips.is_empty() || !playlist.tracks.is_empty()
                    }) {
                        playlists.push(Playlist::default());
                    }
                }
                169 => playlist_flags = Some(u32::from_le_bytes(bytes(&mut file)?)),
                194 | 196 | 199 | 202 | 239 if length <= 65_536 => {
                    let mut data = vec![0; length as usize];
                    file.read_exact(&mut data).ok()?;
                    if id == 199 {
                        let version_text = std::str::from_utf8(&data).ok()?.trim_end_matches('\0');
                        for (part, integer) in version.iter_mut().zip(version_text.split('.')) {
                            *part = integer.parse().ok()?;
                        }
                    } else {
                        let decoded = flp_text(&data, version >= [11, 5, 0]);
                        let title = decoded.trim_end_matches('\0').trim();
                        match id {
                            194 if !title.is_empty() && project.title.is_none() => {
                                project.title = Some(title.to_owned());
                            }
                            196 if !title.is_empty() => project.samples.push(SampleReference {
                                path: PortablePath::new(title),
                                channel,
                                tracks: Vec::new(),
                            }),
                            202 if !title.is_empty() => {
                                project.data = Some(PortablePath::new(title))
                            }
                            239 if !title.is_empty() => {
                                let playlist = playlists.last_mut()?;
                                if let Some(track) = playlist.last_track {
                                    playlist.tracks.insert(track, title.to_owned());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                224 if length <= 32 * 1024 * 1024 => {
                    let mut data = vec![0; length as usize];
                    file.read_exact(&mut data).ok()?;
                    let width = if version < [8, 1, 0] { 20 } else { 24 };
                    if let Some(pattern) = pattern
                        && data.len().is_multiple_of(width)
                    {
                        patterns
                            .entry(pattern)
                            .or_default()
                            .extend(data.chunks_exact(width).map(|note| short(note, 6)));
                    }
                }
                233 if length <= 32 * 1024 * 1024 => {
                    let mut data = vec![0; length as usize];
                    file.read_exact(&mut data).ok()?;
                    playlists
                        .last_mut()?
                        .read_clips(&data, version, playlist_flags);
                }
                238 if length >= 4 => {
                    let id = u32::from_le_bytes(bytes(&mut file)?);
                    let first_track = u32::from(version < [12, 9, 1]);
                    playlists.last_mut()?.last_track = id.checked_sub(first_track);
                    file.seek_relative((length - 4) as i64).ok()?;
                }
                _ => {
                    file.seek_relative(length as i64).ok()?;
                }
            }
        }
        project.bpm =
            modern.or_else(|| Some(u32::from(coarse?) * 1000 + u32::from(fine.unwrap_or(0))))?;
        let mut channel_tracks = HashMap::<u16, BTreeSet<&str>>::new();
        for playlist in &playlists {
            for &(track, item) in &playlist.clips {
                if let Some(name) = playlist.tracks.get(&track) {
                    if item <= PATTERN_BASE {
                        channel_tracks.entry(item).or_default().insert(name);
                    } else if let Some(channels) = patterns.get(&(item - PATTERN_BASE)) {
                        for channel in channels {
                            channel_tracks.entry(*channel).or_default().insert(name);
                        }
                    }
                }
            }
        }
        for reference in &mut project.samples {
            if let Some(tracks) = reference
                .channel
                .and_then(|channel| channel_tracks.get(&channel))
            {
                reference
                    .tracks
                    .extend(tracks.iter().map(|name| (*name).to_owned()));
            }
        }
        (1_000..=999_000).contains(&project.bpm).then_some(project)
    }

    fn affinity(
        &self,
        absolute: &PortablePath,
        relative: &PortablePath,
        folders: &[String],
        sample_name: &str,
    ) -> (u8, usize) {
        if let Some(strength) = self
            .samples
            .iter()
            .filter_map(|reference| reference.path.match_strength(absolute, relative))
            .max()
        {
            return (strength, 0);
        }
        if let Some(data) = &self.data
            && ((!data.absolute && relative.parts.starts_with(&data.parts))
                || (data.absolute
                    && data.parts.len() < absolute.parts.len()
                    && data.parts.len() > absolute.parts.len() - relative.parts.len()
                    && absolute.parts.starts_with(&data.parts)))
        {
            return (2, data.parts.len());
        }
        let matches = |value: &str, name: &str| {
            !name.is_empty()
                && (value == name
                    || value
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.starts_with(' ')))
        };
        let folder_match = folders
            .iter()
            .filter_map(|folder| {
                [&self.name, &self.family]
                    .into_iter()
                    .filter_map(move |name| {
                        (matches(folder, name)
                            || (folder.strip_suffix('x') == Some(name.as_str())
                                && name.bytes().all(|byte| byte.is_ascii_digit())))
                        .then_some(name.len())
                    })
                    .max()
            })
            .max();
        folder_match.map_or_else(
            || {
                [&self.name, &self.family]
                    .into_iter()
                    .filter(|name| {
                        name.chars().any(char::is_alphabetic) && matches(sample_name, name)
                    })
                    .map(|name| (1, name.len()))
                    .max()
                    .unwrap_or_default()
            },
            |strength| (2, strength),
        )
    }
}

const PATTERN_BASE: u16 = 20_480;

#[derive(Default)]
struct Playlist {
    last_track: Option<u32>,
    tracks: HashMap<u32, String>,
    clips: Vec<(u32, u16)>,
}

impl Playlist {
    fn read_clips(&mut self, data: &[u8], version: [u32; 3], flags: Option<u32>) {
        let preferred = if version < [8, 1, 0] {
            28
        } else if version < [20, 99, 1] {
            32
        } else {
            match flags {
                Some(flags) if flags & 2 == 0 => 60,
                Some(flags) if flags & 8 == 0 => 80,
                Some(_) => 88,
                None if version[0] >= 26 => 88,
                None if version[0] >= 24 => 80,
                None => 60,
            }
        };
        let max_track = if version < [10, 8, 0] {
            98
        } else if version < [12, 9, 1] {
            198
        } else {
            499
        };
        let valid = |width| {
            data.len().is_multiple_of(width)
                && data
                    .chunks_exact(width)
                    .all(|item| short(item, 4) == PATTERN_BASE && short(item, 12) <= max_track)
        };
        let width = if valid(preferred) {
            preferred
        } else {
            let mut plausible = [28, 32, 60, 80, 88]
                .into_iter()
                .filter(|&width| valid(width));
            let Some(width) = plausible.next() else {
                return;
            };
            if plausible.next().is_some() {
                return;
            }
            width
        };
        self.clips.extend(
            data.chunks_exact(width)
                .map(|item| (u32::from(max_track - short(item, 12)), short(item, 6))),
        );
    }
}

fn short(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn flp_text(data: &[u8], unicode: bool) -> String {
    if unicode {
        let (units, _) = data.as_chunks::<2>();
        String::from_utf16_lossy(
            &units
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(data).into_owned()
    }
}

struct PortablePath {
    absolute: bool,
    parts: Vec<String>,
}

impl PortablePath {
    fn new(raw: &str) -> Self {
        let clean = raw.replace('\\', "/").to_lowercase();
        let clean = clean.strip_prefix("//?/").unwrap_or(&clean);
        Self {
            absolute: clean.starts_with(['/', '%']) || clean.as_bytes().get(1) == Some(&b':'),
            parts: clean
                .split('/')
                .filter(|part| !matches!(*part, "" | "."))
                .map(str::to_owned)
                .collect(),
        }
    }

    fn match_strength(&self, absolute: &Self, relative: &Self) -> Option<u8> {
        if self.parts == absolute.parts || (!self.absolute && self.parts == relative.parts) {
            Some(4)
        } else if relative.parts.len() > 1 && self.parts.ends_with(&relative.parts) {
            Some(3)
        } else {
            None
        }
    }
}

fn bytes<const N: usize>(file: &mut impl Read) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn var_length(file: &mut impl Read, offset: &mut u64) -> Option<u64> {
    let mut length = 0;
    for shift in (0..35).step_by(7) {
        let [byte] = bytes::<1>(file)?;
        *offset += 1;
        length |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(length);
        }
    }
    None
}

pub(crate) fn resolve(candidates: &[f64], seconds: f64, detected: Option<f64>) -> Option<f64> {
    let mut scored: Vec<_> = candidates
        .iter()
        .filter_map(|&bpm| {
            let bars = tempo::bar_fit(seconds, bpm);
            let rhythm = detected.and_then(|detected| {
                [1.0, 0.5, 2.0]
                    .into_iter()
                    .filter_map(|factor| {
                        let error = (detected * factor / bpm - 1.0).abs();
                        (error < 0.06).then_some(
                            (1.0 - error / 0.06) * if factor == 1.0 { 0.9 } else { 0.55 },
                        )
                    })
                    .max_by(f64::total_cmp)
            });
            (bars.is_some() || rhythm.is_some()).then_some((
                bars.map_or(0.0, |error| 1.3 - error / 0.02) + rhythm.unwrap_or(0.0),
                bpm,
            ))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let &(score, bpm) = scored.first()?;
    (score >= 0.45
        && scored
            .get(1)
            .is_none_or(|runner_up| score - runner_up.0 >= 0.25))
    .then_some(bpm)
}
