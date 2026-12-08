use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::tempdir;
use vasilka_catalog::{Catalog, ImportOptions, IndexOptions, Search, SimilarOptions};

fn wav(
    path: &Path,
    frames: usize,
    rate: u32,
    channels: u16,
    sample: impl Fn(usize, usize) -> i16,
    extras: &[u8],
) {
    let bytes = (frames * usize::from(channels) * 2) as u32;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + bytes + extras.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(channels.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * u32::from(channels) * 2).to_le_bytes());
    wav.extend((channels * 2).to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    for frame in 0..frames {
        for channel in 0..usize::from(channels) {
            wav.extend(sample(frame, channel).to_le_bytes());
        }
    }
    wav.extend(extras);
    fs::write(path, wav).unwrap();
}

fn tone(path: &Path, frequency: f64) {
    wav(
        path,
        4000,
        16000,
        1,
        |i, _| (12000.0 * (std::f64::consts::TAU * frequency * i as f64 / 16000.0).sin()) as i16,
        &[],
    );
}

#[test]
fn overlapping_refresh_keeps_identity_tags_and_exclusions() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("Snares");
    let subtree = root.join("120 BPM");
    fs::create_dir_all(subtree.join("kit")).unwrap();
    fs::create_dir_all(subtree.join("kitten")).unwrap();
    let kick = subtree.join("kit").join("KICK Ąžuolas C#2 125bpm.wav");
    let other = subtree.join("kitten").join("Tylus.wav");
    tone(&kick, 110.0);
    tone(&other, 220.0);
    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    let first = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!(
        (first.discovered, first.decoded, first.file_hashes),
        (2, 2, 2),
        "{first:?}"
    );
    let library = first.library_id.unwrap();
    let query = |text: &str| Search {
        text: text.into(),
        ..Default::default()
    };
    let rows = catalog.search(&query("ąŽuo?as -\"Tylus\"")).unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    let id = row.id;
    assert_eq!(
        catalog
            .search_asset(&query("ąŽuo?as -\"Tylus\""), id)
            .unwrap()
            .unwrap()
            .id,
        id
    );
    assert!(catalog.search_asset(&query("Tylus"), id).unwrap().is_none());
    assert_eq!(
        (row.midi, row.bpm, row.bpm_source.as_deref()),
        (Some(37.0), Some(125.0), Some("filename"))
    );
    assert!(
        row.tags
            .iter()
            .any(|tag| tag.id == "kicks" && tag.provenance == "filename")
    );
    assert!(!row.tags.iter().any(|tag| tag.id == "snares"));
    let folder_tag = catalog.search(&query("snares")).unwrap();
    assert!(folder_tag.iter().any(|row| {
        row.tags
            .iter()
            .any(|tag| tag.id == "snares" && tag.provenance == "folder")
    }));
    let overlap = catalog.index(&subtree, IndexOptions::default()).unwrap();
    assert_eq!(
        (overlap.decoded, overlap.file_hashes, overlap.reused),
        (0, 0, 2)
    );
    let scoped = catalog
        .search(&Search {
            text: "Tylus".into(),
            library: overlap.library_id,
            ..Default::default()
        })
        .unwrap();
    assert!(!scoped[0].tags.iter().any(|tag| tag.id == "snares"));
    catalog
        .set_user(id, Some(true), None, Some("loop"), Some(126.0), Some(45.0))
        .unwrap();
    catalog.set_tag(id, "Kicks", Some(false)).unwrap();
    catalog.set_tag(id, "Patinka", Some(true)).unwrap();
    assert_eq!(
        catalog.search(&query("patinka")).unwrap()[0].bpm,
        Some(126.0)
    );
    assert!(catalog.search(&query("kicks")).unwrap().is_empty());
    let unchanged = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!(
        (unchanged.decoded, unchanged.file_hashes, unchanged.reused),
        (0, 0, 2)
    );
    catalog
        .set_exclusion(&root, Path::new("120 BPM/kit"), true)
        .unwrap();
    let scoped = Search {
        library: Some(library),
        ..Default::default()
    };
    assert_eq!(catalog.search(&scoped).unwrap().len(), 1);
    assert_eq!(catalog.search(&Search::default()).unwrap().len(), 2);
    catalog
        .set_exclusion(&root, Path::new("120 BPM/kit"), false)
        .unwrap();
    let renamed = kick.with_file_name("-Ąžuolas 125bpm.wav");
    fs::rename(kick, &renamed).unwrap();
    let changed = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!((changed.decoded, changed.file_hashes), (1, 1));
    let rows = catalog.search(&query("\"-ąžuo?as\"")).unwrap();
    assert_eq!(rows[0].id, id);
    assert!(rows[0].favorite);
    assert_eq!(rows[0].pitch_source.as_deref(), Some("manual"));
    assert!(
        catalog
            .tags(id)
            .unwrap()
            .iter()
            .any(|tag| tag.id == "kicks" && tag.state == "reject")
    );
    assert_eq!(catalog.diagnostics().unwrap().assets, 2);
}

#[test]
fn cancel_restart_and_changed_read_keep_prior_metadata() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    let source = root.join("one-shot 110bpm.wav");
    let other = root.join("other.wav");
    tone(&source, 440.0);
    tone(&other, 220.0);
    let db = temp.path().join("catalog.sqlite");
    let catalog = Catalog::new(&db);
    catalog.index(&root, IndexOptions::default()).unwrap();
    let id = catalog
        .search(&Search {
            text: "one-shot".into(),
            ..Default::default()
        })
        .unwrap()[0]
        .id;
    catalog.set_tag(id, "manual", Some(true)).unwrap();
    let connection = Connection::open(&db).unwrap();
    connection
        .execute(
            "UPDATE jobs SET state='running' WHERE asset_id=?1 AND stage='file-hash'",
            [id],
        )
        .unwrap();
    let resumed = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!((resumed.decoded, resumed.file_hashes), (0, 1));
    fs::remove_file(&other).unwrap();
    let cancel = AtomicBool::new(false);
    let stop = || cancel.load(Ordering::Relaxed);
    let defer = || {
        cancel.store(true, Ordering::Relaxed);
        false
    };
    let report = catalog
        .index(
            &root,
            IndexOptions {
                stop: &stop,
                defer: &defer,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(report.cancelled);
    assert_eq!(report.marked_missing, 0);
    assert_eq!(catalog.search(&Search::default()).unwrap().len(), 2);
    let changed = AtomicBool::new(false);
    let update = || {
        if !changed.swap(true, Ordering::Relaxed) {
            wav(
                &source,
                8000,
                16000,
                1,
                |i, _| if i % 2 == 0 { 1000 } else { -1000 },
                &[],
            );
        }
        false
    };
    let report = catalog
        .index(
            &root,
            IndexOptions {
                force: true,
                defer: &update,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(report.changed_during_read >= 1);
    let recovered = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!((recovered.decoded, recovered.file_hashes), (1, 1));
    let rows = catalog
        .search(&Search {
            text: "manual".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].sample_class.as_deref(), Some("one-shot"));
    assert_eq!(rows[0].bpm, None);
    let gone = root.with_file_name("offline");
    fs::rename(&root, &gone).unwrap();
    let report = catalog.index(&root, IndexOptions::default()).unwrap();
    assert!(!report.complete_walk);
    assert_eq!(report.marked_missing, 0);
    assert_eq!(catalog.search(&Search::default()).unwrap().len(), 1);
}

#[test]
fn peaks_cover_tail_and_repair_corrupt_cache() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    let path = root.join("Long anti-phase.wav");
    let frames = 91 * 8000 + 13;
    let mut extras = Vec::new();
    extras.extend(b"smpl");
    extras.extend(60_u32.to_le_bytes());
    for word in [0_u32, 0, 0, 72, 0, 0, 0, 1, 0, 1, 0, 16, 40, 0, 0] {
        extras.extend(word.to_le_bytes());
    }
    extras.extend(b"cue ");
    extras.extend(28_u32.to_le_bytes());
    for word in [1_u32, 123, 0, u32::from_le_bytes(*b"data"), 0, 0, 25] {
        extras.extend(word.to_le_bytes());
    }
    wav(
        &path,
        frames,
        8000,
        2,
        |frame, ch| {
            if frame + 1 == frames {
                return if ch == 0 { 30500 } else { -30000 };
            }
            let value =
                (5000.0 * (std::f64::consts::TAU * 220.0 * frame as f64 / 8000.0).sin()) as i16;
            if ch == 0 { value } else { -value }
        },
        &extras,
    );
    let db = temp.path().join("catalog.sqlite");
    let catalog = Catalog::new(&db);
    catalog.index(&root, IndexOptions::default()).unwrap();
    let row = catalog.search(&Search::default()).unwrap().pop().unwrap();
    assert_eq!(
        (row.source_frames, row.analyzed_frames),
        (Some(frames as i64), Some(90 * 8000))
    );
    assert!((row.frequency.unwrap() - 220.0).abs() < 2.0);
    assert_eq!(
        (row.midi, row.class_source.as_deref()),
        (Some(72.0), Some("embedded-loop"))
    );
    let last = (frames as u64).div_ceil(256) - 1;
    let read = || catalog.peak_tile(row.id, 0, last, 1).unwrap();
    let tile = read();
    assert_eq!(tile.frames, frames as u64);
    assert!(tile.bins[0][0][1] > 0.92 && tile.bins[0][1][0] < -0.91);
    let connection = Connection::open(&db).unwrap();
    let (left, right, cue): (i64, i64, i64) = connection
        .query_row(
            "SELECT loop_start,loop_end,json_extract(cues,'$[0].frame') FROM media",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((left, right, cue), (16, 41, 25));
    let artifact: String = connection
        .query_row("SELECT file FROM peak_artifacts", [], |r| r.get(0))
        .unwrap();
    let artifact = db.with_added_extension("peaks").join(artifact);
    let mut bytes = fs::read(&artifact).unwrap();
    bytes[1000] ^= 0x40;
    fs::write(&artifact, bytes).unwrap();
    assert_eq!(read().bins, tile.bins);
    assert!(!artifact.exists());
}

#[test]
fn similar_filters_incomplete_and_never_writes_candidates() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    let file = root.join("Source.wav");
    tone(&file, 440.0);
    tone(&root.join("Same.wav"), 440.0);
    tone(&root.join("Other.wav"), 830.0);
    wav(
        &root.join("kick silence.wav"),
        4000,
        16000,
        1,
        |_, _| 0,
        &[],
    );
    fs::write(root.join("broken.wav"), b"RIFFfile").unwrap();
    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    let indexed = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!((indexed.decoded, indexed.failed), (4, 1));
    assert!(
        catalog
            .search(&Search {
                text: "kick".into(),
                ..Default::default()
            })
            .unwrap()[0]
            .tags
            .is_empty()
    );
    let before = catalog.diagnostics().unwrap().revisions;
    let options = SimilarOptions {
        path: &file,
        start: 0,
        end: None,
        library: None,
        stop: &|| false,
    };
    let mut scored = catalog.similar(options).unwrap();
    assert!(scored.reused_source);
    assert_eq!(scored.incomplete, 1);
    assert!(scored.matches[0].path.ends_with("Same.wav"));
    assert!(scored.matches[0].similarity > 99.99);
    assert_eq!(scored.matches.last().unwrap().similarity, 0.0);
    scored.rerank([0.0; 5]);
    assert!(scored.matches.iter().all(|row| row.similarity == 0.0));
    let crop = catalog
        .similar(SimilarOptions {
            path: &file,
            start: 100,
            end: Some(500),
            library: None,
            stop: &|| false,
        })
        .unwrap();
    assert!(!crop.reused_source);
    assert_eq!(catalog.diagnostics().unwrap().revisions, before);
}

#[test]
fn python_import_reads_committed_wal_and_preserves_membership_conflicts() {
    let temp = tempdir().unwrap();
    let source = temp.path().join("python.sqlite");
    let target = temp.path().join("rust.sqlite");
    let root = temp.path().join("Biblioteka");
    let nested = root.join("Snares");
    fs::create_dir_all(&nested).unwrap();
    let path = nested.join("Žąsis.wav");
    tone(&path, 220.0);
    let db = Connection::open(&source).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; PRAGMA user_version=4;
        CREATE TABLE libraries(id,root,name,active,position);
        CREATE TABLE samples(id,library_id,path,size,mtime_ns,added,missing,favorite,favorite_added,hidden,tags,overrides,analysis,file_hash,pcm_hash);
        CREATE TABLE settings(key,value); CREATE TABLE folder_favorites(path,added); CREATE TABLE library_exclusions(library_id,prefix);
        CREATE TABLE projects(id,name,target,auto_export,position); CREATE TABLE project_items(id,project_id,parent_id,name,source,color,position);
        CREATE TABLE project_export_settings(project_id,options); CREATE TABLE folder_export_settings(item_id,options);
        CREATE TABLE edit_versions(path,root_path,parent_path,version,recipe,created,state,details);
        INSERT INTO settings VALUES('synonyms','[[\"kick\",\"bd\"]]');
        INSERT INTO projects VALUES(1,'Project',NULL,0,0);
        INSERT INTO project_items VALUES(1,1,NULL,'Folder',NULL,'',0);
        INSERT INTO project_export_settings VALUES(1,'{\"mode\":\"custom\"}');
        INSERT INTO folder_export_settings VALUES(1,'{\"mode\":\"inherit\"}');").unwrap();
    let root = root.to_str().unwrap();
    let nested = nested.to_str().unwrap();
    let path = path.to_str().unwrap();
    let legacy_child = Path::new(nested).join("Legacy color");
    let random_child = Path::new(nested).join("Random color");
    for (key, payload) in [
        (
            "library_folder_colors",
            json!({ (legacy_child.to_str().unwrap()): "#cc8844" }),
        ),
        ("library_manual_folder_colors", json!({ (root): "#00bb99" })),
        (
            "library_random_folder_colors",
            json!({ (random_child.to_str().unwrap()): "#224466" }),
        ),
        ("library_main_folders", json!([random_child])),
    ] {
        db.execute(
            "INSERT INTO settings VALUES (?1,?2)",
            params![key, payload.to_string()],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO libraries VALUES (2,?1,'Outer',1,0),(3,?2,'Inner',1,1)",
        params![root, nested],
    )
    .unwrap();
    let analysis=json!({"duration":0.25,"analysis_duration":0.25,"sample_rate":16000,"channels":1,"rms":-12.0,
        "auto_tags":[{"id":"snares","source":"filename"}],"sound_class":"LOOP",
        "feature_version":"librosa-0.11-mel-motion-mfcc-chroma-envelope-v3",
        "features": {"overall":vec![0.1;6],"spectrum":vec![0.1;128],"timbre":vec![0.1;26],"pitch":vec![0.1;12],"amplitude":vec![0.1;64]}}).to_string();
    db.execute("INSERT INTO samples VALUES(4,2,?1,8000,123,1.0,0,1,2.0,0,'outer','{\"rejected_tags\":[\"snares\"],\"bpm\":125}',?2,NULL,NULL),
        (5,3,?1,8000,123,1.0,0,0,NULL,0,'inner','{}',?2,NULL,NULL)",params![path,analysis]).unwrap();
    db.execute(
        "INSERT INTO project_items VALUES(2,1,1,'Sample',?1,'',0)",
        [path],
    )
    .unwrap();
    db.execute(
        "INSERT INTO edit_versions VALUES(?1,?2,?2,1,'{}',5.0,'ready','{}')",
        params![format!("{path}.edit.wav"), path],
    )
    .unwrap();
    let catalog = Catalog::new(&target);
    let dry = catalog
        .import_python(
            &source,
            &ImportOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!target.exists());
    assert_eq!(dry.memberships, 2);
    let report = catalog
        .import_python(&source, &ImportOptions::default())
        .unwrap();
    assert_eq!(
        (
            report.assets,
            report.memberships,
            report.duplicate_paths,
            report.conflicting_membership_metadata,
            report.legacy_dsp
        ),
        (1, 2, 1, 1, 1)
    );
    let outer = catalog.search(&Search::default()).unwrap();
    assert!(outer[0].favorite);
    assert_eq!(outer[0].bpm, Some(125.0));
    assert!(!outer[0].tags.iter().any(|tag| tag.id == "snares"));
    let inner = catalog
        .search(&Search {
            library: Some(3),
            ..Default::default()
        })
        .unwrap();
    assert!(!inner[0].favorite);
    assert!(inner[0].tags.iter().any(|tag| tag.id == "snares"));
    let original_color = |path: &Path| {
        catalog
            .folder_preferences()
            .unwrap()
            .into_iter()
            .find(|row| row.path == path)
            .and_then(|row| row.color)
    };
    assert_eq!(original_color(Path::new(root)).as_deref(), Some("#00bb99"));
    assert_eq!(original_color(&legacy_child).as_deref(), Some("#cc8844"));
    assert_eq!(original_color(&random_child).as_deref(), Some("#224466"));
    catalog.set_inherit_legacy_folder_colors(true).unwrap();
    assert!(catalog.inherits_legacy_folder_colors().unwrap());
    assert!(original_color(&legacy_child).is_none());
    assert_eq!(original_color(&random_child).as_deref(), Some("#224466"));
    catalog.set_inherit_legacy_folder_colors(false).unwrap();
    assert_eq!(original_color(&legacy_child).as_deref(), Some("#cc8844"));
    catalog
        .folder_preference(&random_child, Some(Some("#ffbbcc")), None, None)
        .unwrap();
    assert_eq!(original_color(&random_child).as_deref(), Some("#ffbbcc"));

    let asset = outer[0].id;
    catalog.set_tag(asset, "outer", Some(false)).unwrap();
    catalog.reset_many_overrides(&[asset]).unwrap();
    let reset = catalog.search(&Search::default()).unwrap().pop().unwrap();
    assert!(!reset.tags.iter().any(|tag| tag.id == "outer"));
    assert!(reset.tags.iter().any(|tag| tag.id == "snares"));
    catalog
        .replace_manual_tags(&[asset], "Copper, studio copper")
        .unwrap();
    let replaced = catalog
        .search(&Search {
            library: Some(3),
            ..Default::default()
        })
        .unwrap()
        .pop()
        .unwrap();
    assert!(replaced.tags.iter().any(|tag| tag.id == "copper"));
    assert!(replaced.tags.iter().any(|tag| tag.id == "studio"));
    assert!(!replaced.tags.iter().any(|tag| tag.id == "inner"));
    assert_eq!(
        db.query_row("SELECT tags FROM samples WHERE id=4", [], |row| row
            .get::<_, String>(0))
            .unwrap(),
        "outer"
    );
    assert_eq!(catalog.diagnostics().unwrap().foreign_key_errors, 0);
    assert!(
        catalog
            .import_python(&source, &ImportOptions::default())
            .is_err()
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
}
