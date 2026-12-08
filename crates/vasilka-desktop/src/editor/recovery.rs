use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::NamedTempFile;
use vasilka_catalog::Result;
use vasilka_media::Clip;

use super::{Output, RenderRecipe};

const FORMAT: u32 = 1;
const MANIFEST: &str = "draft.json";
const LOCK: &str = "draft.lock";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub selection: Option<(u64, u64)>,
    pub cursor: u64,
}

pub(super) struct CheckpointKey {
    pub pcm: Weak<Clip>,
    pub recipe: RenderRecipe,
    pub output: Output,
    pub position: Position,
}

impl PartialEq for CheckpointKey {
    fn eq(&self, other: &Self) -> bool {
        self.pcm.ptr_eq(&other.pcm)
            && self.recipe == other.recipe
            && self.output == other.output
            && self.position == other.position
    }
}

#[derive(Clone)]
pub struct Choice {
    pub id: String,
    pub source: PathBuf,
}

pub(super) struct Checkpoint {
    pub source: PathBuf,
    pub file: Option<Arc<NamedTempFile>>,
    pub edits: Arc<Vec<Value>>,
    pub recipe: RenderRecipe,
    pub output: Output,
    pub position: Position,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SourceStamp {
    bytes: u64,
    modified: SystemTime,
}

impl SourceStamp {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::metadata(path)?;
        Ok(Self {
            bytes: metadata.len(),
            modified: metadata.modified()?,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: u32,
    revision: u64,
    audio_revision: Option<u64>,
    source: PathBuf,
    source_stamp: Option<SourceStamp>,
    edits: Vec<Value>,
    recipe: RenderRecipe,
    crop_enabled: bool,
    output: Output,
    position: Position,
}

struct Slot {
    path: PathBuf,
    lock: File,
    manifest: Option<Manifest>,
    working: Option<PathBuf>,
}

impl Slot {
    fn create(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let directory = tempfile::Builder::new().prefix("draft-").tempdir_in(root)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(directory.path().join(LOCK))?;
        lock.try_lock()?;
        Ok(Self {
            path: directory.keep(),
            lock,
            manifest: None,
            working: None,
        })
    }

    fn open(root: &Path, id: &str) -> Result<Self> {
        if !id.starts_with("draft-")
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err("Invalid recovery draft identifier".into());
        }
        let path = root.join(id);
        if !fs::symlink_metadata(&path)?.file_type().is_dir() {
            return Err("Invalid recovery draft directory".into());
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.join(LOCK))?;
        lock.try_lock()?;
        let file = File::open(path.join(MANIFEST))?;
        let mut manifest: Manifest = serde_json::from_reader(&file)?;
        if manifest.format != FORMAT {
            return Err("Unsupported recovery draft version".into());
        }
        if manifest.crop_enabled && manifest.recipe.crop.is_none() {
            manifest.recipe.crop = Some(None);
        }
        Ok(Self {
            path,
            lock,
            manifest: Some(manifest),
            working: None,
        })
    }

    fn pcm(&self, revision: u64) -> PathBuf {
        self.path.join(format!("working-{revision}.wav"))
    }

    fn checkpoint(&mut self, draft: Checkpoint) -> Result<()> {
        let previous = self
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.audio_revision);
        let mut revision = self
            .manifest
            .as_ref()
            .map_or(0, |manifest| manifest.revision);
        loop {
            revision = revision
                .checked_add(1)
                .ok_or("Recovery revision limit exceeded")?;
            if !self.pcm(revision).try_exists()? {
                break;
            }
        }
        let working = draft.file.as_ref().map(|file| file.path().to_path_buf());
        let audio_revision = match &working {
            Some(path) if previous.is_none() || self.working.as_ref() != Some(path) => {
                let target = self.pcm(revision);
                if fs::hard_link(path, &target).is_err() {
                    let mut temporary = NamedTempFile::new_in(&self.path)?;
                    io::copy(&mut File::open(path)?, temporary.as_file_mut())?;
                    temporary.persist_noclobber(&target)?;
                }
                OpenOptions::new().write(true).open(&target)?.sync_all()?;
                Some(revision)
            }
            Some(_) => previous,
            None => None,
        };
        let source_stamp = if self.manifest.is_some() {
            self.manifest
                .as_ref()
                .and_then(|manifest| manifest.source_stamp.clone())
        } else {
            SourceStamp::read(&draft.source).ok()
        };
        let manifest = Manifest {
            format: FORMAT,
            revision,
            audio_revision,
            source: draft.source,
            source_stamp,
            edits: (*draft.edits).clone(),
            crop_enabled: draft.recipe.crop.is_some(),
            recipe: draft.recipe,
            output: draft.output,
            position: draft.position,
        };
        let mut temp = NamedTempFile::new_in(&self.path)?;
        serde_json::to_writer(temp.as_file_mut(), &manifest)?;
        temp.as_file_mut().sync_all()?;
        temp.persist(self.path.join(MANIFEST))?;
        self.working = working;
        self.manifest = Some(manifest);
        if let Some(previous) = previous.filter(|&old| Some(old) != audio_revision) {
            let _ = fs::remove_file(self.pcm(previous));
        }
        Ok(())
    }

    fn retire(self) -> Result<()> {
        fs::remove_file(self.path.join(MANIFEST)).or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error)
            }
        })?;
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|name| {
                name.strip_prefix("working-")
                    .and_then(|tail| tail.strip_suffix(".wav"))
                    .is_some_and(|number| number.parse::<u64>().is_ok())
            }) && entry.file_type()?.is_file()
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        drop(self.lock);
        let _ = fs::remove_file(self.path.join(LOCK));
        let _ = fs::remove_dir(self.path);
        Ok(())
    }
}

pub(super) struct Opened {
    pub source: PathBuf,
    pub clip: Clip,
    pub stored_pcm: bool,
    pub edits: Arc<Vec<Value>>,
    pub recipe: RenderRecipe,
    pub output: Output,
    pub position: Position,
    pub changed_source: bool,
}

pub(super) struct Journal {
    root: PathBuf,
    active: Option<(u64, Slot)>,
}

impl Journal {
    pub fn new(catalog_path: &Path) -> Self {
        Self {
            root: catalog_path.with_added_extension("drafts"),
            active: None,
        }
    }

    pub fn choices(&self) -> Result<Vec<Choice>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut choices = Vec::new();
        for entry in entries {
            let entry = entry?;
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if let Ok(slot) = Slot::open(&self.root, &id)
                && let Some(manifest) = &slot.manifest
            {
                let at = fs::metadata(slot.path.join(MANIFEST)).and_then(|meta| meta.modified());
                choices.push((
                    at.ok(),
                    Choice {
                        id,
                        source: manifest.source.clone(),
                    },
                ));
            }
        }
        choices.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        Ok(choices.into_iter().map(|(_, choice)| choice).collect())
    }

    pub fn checkpoint(&mut self, sequence: u64, draft: Checkpoint) -> Result<()> {
        if self
            .active
            .as_ref()
            .is_none_or(|(owner, _)| *owner != sequence)
        {
            self.active = Some((sequence, Slot::create(&self.root)?));
        }
        self.active.as_mut().unwrap().1.checkpoint(draft)
    }

    pub fn clear(&mut self, sequence: u64) -> Result<()> {
        if self
            .active
            .as_ref()
            .is_some_and(|(owner, _)| *owner == sequence)
            && let Some((_, slot)) = self.active.take()
        {
            slot.retire()?;
        }
        Ok(())
    }

    pub fn discard(&self, id: &str) -> Result<()> {
        Slot::open(&self.root, id)?.retire()
    }

    pub fn abandon(&mut self, sequence: u64) {
        if self
            .active
            .as_ref()
            .is_some_and(|(owner, _)| *owner == sequence)
        {
            self.active = None;
        }
    }

    pub fn restore(&mut self, sequence: u64, id: &str) -> Result<Opened> {
        let slot = Slot::open(&self.root, id)?;
        let manifest = slot.manifest.as_ref().unwrap();
        let changed_source = SourceStamp::read(&manifest.source).ok() != manifest.source_stamp;
        let pcm = manifest.audio_revision.map(|rev| slot.pcm(rev));
        if pcm.is_none() && changed_source {
            return Err(
                "The original audio changed before the recovery point could be restored".into(),
            );
        }
        let clip = Clip::load(pcm.as_deref().unwrap_or(&manifest.source))?;
        let opened = Opened {
            source: manifest.source.clone(),
            clip,
            stored_pcm: pcm.is_some(),
            edits: Arc::new(manifest.edits.clone()),
            recipe: manifest.recipe.clone(),
            output: manifest.output,
            position: manifest.position,
            changed_source,
        };
        self.active = Some((sequence, slot));
        Ok(opened)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vasilka_media::{Cue, Encoding, WaveMarkers};

    fn clip() -> Clip {
        Clip {
            data: (0..100).map(|frame| frame as f32 * 0.006).collect(),
            rate: 48000,
            channels: 1,
            markers: WaveMarkers {
                cues: vec![Cue {
                    id: 1,
                    frame: 33,
                    label: Some("Take 1".into()),
                }],
                forward_loop: Some((20, 80)),
                ..Default::default()
            },
        }
    }

    fn checkpoint(source: &Path, file: Option<Arc<NamedTempFile>>) -> Checkpoint {
        Checkpoint {
            source: source.into(),
            file,
            edits: Arc::new(vec![serde_json::json!({"operation":"Reverse"})]),
            recipe: RenderRecipe {
                crop: Some(None),
                gain: -3.0,
                ..Default::default()
            },
            output: Output {
                encoding: Encoding::Pcm24,
                rate: 44100,
                channels: 2,
                midi: Some(48),
                bpm: Some(120.0),
            },
            position: Position {
                selection: Some((20, 50)),
                cursor: 30,
            },
        }
    }

    #[test]
    fn restores_committed_pcm_and_staged_settings_after_the_editor_drops() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = directory.path().join("catalog.sqlite");
        let source = directory.path().join("original.wav");
        let mut edited = clip();
        edited
            .write_wav(&mut File::create(&source).unwrap(), Encoding::Float32)
            .unwrap();
        edited.reverse(0..edited.frames());
        let mut work = NamedTempFile::new_in(directory.path()).unwrap();
        edited
            .write_wav(work.as_file_mut(), Encoding::Float32)
            .unwrap();

        let mut journal = Journal::new(&catalog);
        let work = Arc::new(work);
        journal
            .checkpoint(9, checkpoint(&source, Some(work.clone())))
            .unwrap();
        let mut update = checkpoint(&source, Some(work));
        update.recipe.gain = -6.0;
        journal.checkpoint(9, update).unwrap();
        assert!(Journal::new(&catalog).choices().unwrap().is_empty());
        drop(journal);
        let mut journal = Journal::new(&catalog);
        let published = journal.choices().unwrap();
        assert_eq!(published.len(), 1);
        let opened = journal.restore(10, &published[0].id).unwrap();
        assert_eq!(opened.clip.data, edited.data);
        assert_eq!(opened.clip.markers.cues[0].frame, 66);
        assert_eq!(opened.clip.markers.forward_loop, Some((20, 80)));
        assert_eq!(opened.recipe.crop, Some(None));
        assert_eq!(opened.recipe.gain, -6.0);
        assert_eq!(opened.output.midi, Some(48));
        assert_eq!(opened.position.selection, Some((20, 50)));
        assert!(!opened.changed_source);
        journal.clear(9).unwrap();
        assert!(journal.root.join(&published[0].id).exists());
        journal.clear(10).unwrap();
        assert!(journal.choices().unwrap().is_empty());
        assert_eq!(Clip::load(&source).unwrap().data, clip().data);
    }

    #[test]
    fn leaves_a_settings_only_draft_available_if_its_source_changed() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = directory.path().join("catalog.sqlite");
        let source = directory.path().join("original.wav");
        clip()
            .write_wav(&mut File::create(&source).unwrap(), Encoding::Float32)
            .unwrap();
        let mut journal = Journal::new(&catalog);
        journal.checkpoint(1, checkpoint(&source, None)).unwrap();
        drop(journal);
        fs::write(&source, b"changed").unwrap();
        let mut journal = Journal::new(&catalog);
        let drafts = journal.choices().unwrap();
        assert!(journal.restore(2, &drafts[0].id).is_err());
        assert_eq!(journal.choices().unwrap().len(), 1);
        journal.discard(&drafts[0].id).unwrap();
        assert!(journal.choices().unwrap().is_empty());
        assert_eq!(fs::read(&source).unwrap(), b"changed");
    }
}
