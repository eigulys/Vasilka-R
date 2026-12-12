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
fn explicit_analysis_threads_can_exceed_auto_but_not_cpu_capacity() {
    let count = IndexOptions::analysis_workers;
    assert_eq!(count(0, 1), 1);
    assert_eq!(count(0, 4), 2);
    assert_eq!(count(0, 8), 4);
    assert_eq!(count(6, 8), 6);
    assert_eq!(count(32, 32), 32);
    assert_eq!(count(32, 2), 2);
}

fn drop_flp_columns(connection: &Connection) {
    connection
        .execute_batch(
            "ALTER TABLE library_assets DROP COLUMN flp_bpm;
             ALTER TABLE library_assets DROP COLUMN flp_candidates;
             ALTER TABLE library_assets DROP COLUMN flp_loop;
             ALTER TABLE library_assets DROP COLUMN flp_metadata;",
        )
        .unwrap();
}

fn flp(path: &Path, events: &[u8]) {
    let mut file = b"FLhd\x06\0\0\0\0\0\x01\0\x60\0FLdt".to_vec();
    file.extend((events.len() as u32).to_le_bytes());
    file.extend(events);
    fs::write(path, file).unwrap();
}

fn modern_flp(path: &Path, bpm: u32, sample: Option<&str>) {
    let mut events = vec![156];
    events.extend((bpm * 1000).to_le_bytes());
    events.extend(b"\xc7\x0721.2.0\0");
    if let Some(sample) = sample {
        let text: Vec<_> = sample
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        events.extend([196, u8::try_from(text.len()).unwrap()]);
        events.extend(text);
    }
    flp(path, &events);
}

#[test]
fn flp_metadata_follows_playlist_tracks_and_only_dates_related_samples() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    let project = root.join("session");
    fs::create_dir_all(&project).unwrap();
    let mut events = vec![156];
    events.extend(106000_u32.to_le_bytes());
    events.extend(b"\xc7\x0721.2.0\0");
    let text = |events: &mut Vec<u8>, id, text: &str| {
        let value: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        events.extend([id, u8::try_from(value.len()).unwrap()]);
        events.extend(value);
    };
    text(&mut events, 194, "Žiemos sesija");
    events.extend([64, 3, 0]);
    text(&mut events, 196, "take.wav");
    events.extend([65, 12, 0, 224, 24]);
    let mut note = [0; 24];
    note[6] = 3;
    events.extend(note);
    let clip = |index: u16, track: u16| {
        let mut item = [0; 60];
        item[4..6].copy_from_slice(&20480_u16.to_le_bytes());
        item[6..8].copy_from_slice(&index.to_le_bytes());
        item[12..14].copy_from_slice(&(499_u16 - track).to_le_bytes());
        item
    };
    events.extend([99, 1, 0, 233, 120]);
    events.extend(clip(3, 0));
    events.extend(clip(20480 + 12, 1));
    events.extend([238, 4, 0, 0, 0, 0]);
    text(&mut events, 239, "Guitar");
    events.extend([238, 4, 1, 0, 0, 0]);
    text(&mut events, 239, "Ritmas");
    events.extend([99, 2, 0, 233, 60]);
    events.extend(clip(3, 0));
    events.extend([238, 4, 0, 0, 0, 0]);
    text(&mut events, 239, "Antras miksas");
    let project_file = project.join("fallback.flp");
    flp(&project_file, &events);

    let mut broadcast = b"bext".to_vec();
    broadcast.extend(602_u32.to_le_bytes());
    broadcast.resize(610, 0);
    broadcast[328..338].copy_from_slice(b"2012-08-16");
    for path in [project.join("take.wav"), root.join("ordinary.wav")] {
        wav(&path, 8000, 16000, 1, |_, _| 1000, &broadcast);
    }

    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    catalog.index(&root, IndexOptions::default()).unwrap();
    let rows = catalog.search(&Search::default()).unwrap();
    let take = rows.iter().find(|row| row.filename == "take.wav").unwrap();
    assert!(
        take.tags
            .iter()
            .any(|tag| tag.id == "fls" && tag.label == "FLS")
    );
    assert!(
        take.tags
            .iter()
            .any(|tag| tag.id == "guitars" && tag.provenance == "fl-studio")
    );
    let metadata = take.fl_studio.as_ref().unwrap();
    assert_eq!(metadata.projects.len(), 1);
    assert_eq!(metadata.projects[0].name, "Žiemos sesija");
    assert_eq!(
        metadata.projects[0].tracks,
        ["Antras miksas", "Guitar", "Ritmas"]
    );
    assert_eq!(metadata.creation.unwrap().year, 2012);
    assert_eq!(
        metadata.creation.unwrap().source,
        vasilka_catalog::CreationSource::AudioMetadata
    );
    assert!(
        rows.iter()
            .find(|row| row.filename == "ordinary.wav")
            .unwrap()
            .fl_studio
            .is_none()
    );

    let connection = Connection::open(catalog.path()).unwrap();
    connection
        .execute_batch(
            "DELETE FROM membership_tags WHERE tag_id='fls';
         DELETE FROM tags WHERE id='fls';
         PRAGMA user_version=10;",
        )
        .unwrap();
    drop(connection);
    catalog.initialize().unwrap();
    assert_eq!(
        catalog
            .search(&Search {
                tag_groups: vec![vec!["FLS".into()]],
                ..Default::default()
            })
            .unwrap()
            .iter()
            .map(|row| row.filename.as_str())
            .collect::<Vec<_>>(),
        ["take.wav"]
    );

    fs::remove_file(project_file).unwrap();
    let report = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!(report.decoded, 0);
    assert!(
        catalog
            .search(&Search::default())
            .unwrap()
            .iter()
            .all(|row| row.fl_studio.is_none() && row.tags.iter().all(|tag| tag.id != "fls"))
    );
}

#[test]
fn flp_tempo_uses_project_context_and_refreshes_when_only_projects_change() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir_all(root.join("4x")).unwrap();
    flp(&root.join("4.flp"), &[93, 0, 0, 66, 106, 0]);
    modern_flp(&root.join("4_2.FLP"), 106, None);
    modern_flp(&root.join("Other.flp"), 92, Some("būgnų loop.wav"));
    fs::write(root.join("broken.flp"), b"FLhd").unwrap();

    let steady = |path: &str, seconds: f64| {
        wav(
            &root.join(path),
            (16000.0 * seconds).round() as usize,
            16000,
            1,
            |i, _| (10000.0 * (std::f64::consts::TAU * 220.0 * i as f64 / 16000.0).sin()) as i16,
            &[],
        );
    };
    steady("4x/guitar.wav", 480.0 / 106.0);
    steady("4x/one-shot.wav", 480.0 / 106.0);
    steady("būgnų loop.wav", 0.4);
    steady("fallback loop.wav", 480.0 / 92.0);
    steady("unresolved loop.wav", 0.4);
    steady("4x/loop 123bpm.wav", 0.4);

    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    let indexed = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!(
        (indexed.discovered, indexed.decoded, indexed.failed),
        (6, 6, 0)
    );
    let row = |name| {
        catalog
            .search(&Search {
                limit: 20,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .find(|row| row.filename == name)
            .unwrap()
    };
    let guitar = row("guitar.wav");
    assert_eq!(guitar.sample_class.as_deref(), Some("loop"));
    assert_eq!(guitar.bpm, Some(106.0));
    assert_eq!(guitar.bpm_source.as_deref(), Some("fl-studio-project"));
    assert_eq!(row("one-shot.wav").bpm, None);
    assert_eq!(row("būgnų loop.wav").bpm, Some(92.0));
    let fallback = row("fallback loop.wav");
    assert_eq!(fallback.bpm, Some(92.0));
    assert_eq!(fallback.bpm_source.as_deref(), Some("fl-studio-audio"));
    let unresolved = row("unresolved loop.wav");
    assert_eq!(unresolved.bpm, None);
    assert!(unresolved.fl_studio.is_some());
    assert!(unresolved.tags.iter().any(|tag| tag.id == "fls"));
    assert_eq!(row("loop 123bpm.wav").bpm, Some(106.0));

    modern_flp(&root.join("Other.flp"), 96, Some("būgnų loop.wav"));
    let refreshed = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!((refreshed.decoded, refreshed.reused), (0, 6));
    assert_eq!(row("būgnų loop.wav").bpm, Some(96.0));
    fs::remove_file(root.join("Other.flp")).unwrap();
    catalog
        .index_file(&root.join("būgnų loop.wav"), IndexOptions::default())
        .unwrap();
    assert_eq!(row("būgnų loop.wav").bpm, Some(106.0));
}

#[test]
fn edit_tags_keeps_unchanged_automatic_tags_and_preserves_multiword_tags() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    tone(&root.join("kick.wav"), 120.0);
    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    catalog.index(&root, IndexOptions::default()).unwrap();
    let row = || catalog.search(&Search::default()).unwrap().remove(0);
    let id = row().id;

    catalog
        .edit_tags(&[id], "Kicks, beat box; room sound", "Kicks")
        .unwrap();
    let tags = row().tags;
    assert!(
        tags.iter()
            .any(|tag| tag.id == "kicks" && tag.state == "automatic")
    );
    for expected in ["beat box", "room sound"] {
        assert!(
            tags.iter()
                .any(|tag| tag.id == expected && tag.state == "add")
        );
    }
    assert!(
        tags.iter()
            .all(|tag| !["beat", "box", "room", "sound"].contains(&tag.id.as_str()))
    );

    catalog
        .edit_tags(&[id], "room sound", "Kicks; beat box, room sound")
        .unwrap();
    let tags = row().tags;
    assert!(
        tags.iter()
            .all(|tag| !["kicks", "beat box"].contains(&tag.id.as_str()))
    );
    assert!(tags.iter().any(|tag| tag.id == "room sound"));
}

#[test]
fn random_skips_a_wav_that_lost_its_data_chunk_after_indexing() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    let broken = root.join("broken.wav");
    let good = root.join("good.wav");
    tone(&broken, 220.0);
    tone(&good, 330.0);
    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    catalog.index(&root, IndexOptions::default()).unwrap();

    let mut wav = fs::read(&broken).unwrap();
    assert_eq!(&wav[36..40], b"data");
    wav[36..40].copy_from_slice(b"JUNK");
    fs::write(&broken, wav).unwrap();
    let mut search = Search {
        text: "broken".into(),
        include_missing: true,
        ..Default::default()
    };
    assert_eq!(catalog.search(&search).unwrap().len(), 1);
    let Err(error) = vasilka_media::PcmSource::open_native(&broken) else {
        panic!("WAV without a data chunk opened");
    };
    assert!(error.to_string().contains("missing data chunk"), "{error}");
    assert!(catalog.random_asset(&search).unwrap().is_none());

    search.text.clear();
    assert_eq!(
        catalog.random_asset(&search).unwrap().unwrap().source,
        good.canonicalize().unwrap()
    );
    assert!(
        catalog
            .random_asset_cancellable(&search, &|| true)
            .unwrap()
            .is_none()
    );
    fs::remove_file(good).unwrap();
    assert!(catalog.random_asset(&search).unwrap().is_none());
}

#[test]
fn discovery_skips_wavs_without_data_and_indexes_digital_silence() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    let silence = root.join("silent.wav");
    wav(&silence, 4000, 16000, 1, |_, _| 0, &[]);
    let mut missing_data = fs::read(&silence).unwrap();
    missing_data[36..40].copy_from_slice(b"JUNK");
    fs::write(root.join("missing-data.wav"), missing_data).unwrap();
    wav(&root.join("zero-length.wav"), 0, 16000, 1, |_, _| 0, &[]);
    fs::write(root.join("empty.WAV"), []).unwrap();

    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    let first = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!(
        (
            first.discovered,
            first.decoded,
            first.file_hashes,
            first.failed
        ),
        (1, 1, 1, 0)
    );
    assert_eq!(first.skipped_empty_wavs, 3);
    assert_eq!(catalog.diagnostics().unwrap().assets, 1);
    let rows = catalog.search(&Search::default()).unwrap();
    assert_eq!(rows[0].filename, "silent.wav");
    assert_eq!(rows[0].source_frames, Some(4000));
    let again = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!(
        (
            again.skipped_empty_wavs,
            again.decoded,
            again.file_hashes,
            again.reused
        ),
        (3, 0, 0, 1)
    );
}

#[test]
fn refresh_hides_newly_empty_wavs_across_overlapping_libraries_and_restores_repaired_files() {
    let temp = tempdir().unwrap();
    let outer = temp.path().join("library");
    let inner = outer.join("nested");
    fs::create_dir_all(&inner).unwrap();
    let file = inner.join("take.wav");
    tone(&file, 220.0);
    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    let outer_id = catalog
        .index(&outer, IndexOptions::default())
        .unwrap()
        .library_id
        .unwrap();
    let inner_id = catalog
        .index(&inner, IndexOptions::default())
        .unwrap()
        .library_id
        .unwrap();
    let row = catalog.search(&Search::default()).unwrap().remove(0);
    catalog
        .set_user(row.id, Some(true), None, None, None, None)
        .unwrap();
    catalog
        .set_tag(row.id, "only this file", Some(true))
        .unwrap();

    wav(&file, 0, 16000, 1, |_, _| 0, &[]);
    let skipped = catalog.index_file(&file, IndexOptions::default()).unwrap();
    assert_eq!(
        (
            skipped.skipped_empty_wavs,
            skipped.failed,
            skipped.marked_missing
        ),
        (1, 0, 0)
    );
    let favorites = Search {
        favorite: Some(true),
        include_missing: true,
        ..Search::default()
    };
    assert!(catalog.search(&favorites).unwrap().is_empty());
    assert!(
        catalog
            .used_vocabulary()
            .unwrap()
            .iter()
            .all(|(id, _, _)| id != "only this file")
    );
    assert!(catalog.folders(outer_id, None).unwrap().is_empty());
    assert!(catalog.folders(inner_id, None).unwrap().is_empty());
    assert!(file.is_file());

    tone(&file, 330.0);
    let restored = catalog.index_file(&file, IndexOptions::default()).unwrap();
    assert_eq!((restored.skipped_empty_wavs, restored.decoded), (0, 1));
    let recovered = catalog.search(&favorites).unwrap().remove(0);
    assert_eq!(recovered.id, row.id);
    assert!(recovered.tags.iter().any(|tag| tag.id == "only this file"));
    assert_eq!(catalog.folders(outer_id, None).unwrap()[0].asset_count, 1);
    assert_eq!(catalog.folders(inner_id, None).unwrap()[0].asset_count, 1);
}

#[test]
fn older_catalog_hides_previously_reported_empty_wavs_on_migration() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    tone(&root.join("old.wav"), 220.0);
    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    let library = catalog
        .index(&root, IndexOptions::default())
        .unwrap()
        .library_id
        .unwrap();
    let connection = Connection::open(catalog.path()).unwrap();
    connection
        .execute_batch(
            "DROP TABLE empty_wave_assets;
         UPDATE jobs SET state='failed',error='unsupported feature: wav: missing data chunk'
         WHERE stage='decode';
         PRAGMA user_version=11;",
        )
        .unwrap();
    drop(connection);
    catalog.initialize().unwrap();

    assert!(
        catalog
            .search(&Search {
                include_missing: true,
                ..Search::default()
            })
            .unwrap()
            .is_empty()
    );
    assert!(catalog.folders(library, None).unwrap().is_empty());
    assert_eq!(catalog.diagnostics().unwrap().schema, 12);
}

#[test]
fn older_catalog_gains_filename_tags_and_reclassifies_tonal_phrases() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    tone(&root.join("BassArp.wav"), 220.0);
    tone(&root.join("kick.wav"), 120.0);
    wav(
        &root.join("kaire 1.wav"),
        16000 * 9,
        16000,
        1,
        |i, _| (12000.0 * (std::f64::consts::TAU * 220.0 * i as f64 / 16000.0).sin()) as i16,
        &[],
    );
    let db = temp.path().join("catalog.sqlite");
    let catalog = Catalog::new(&db);
    catalog.index(&root, IndexOptions::default()).unwrap();
    let phrase = catalog
        .search(&Search {
            text: "kaire".into(),
            ..Default::default()
        })
        .unwrap()
        .remove(0);
    assert_eq!(phrase.sample_class.as_deref(), Some("loop"));
    let connection = Connection::open(&db).unwrap();
    drop_flp_columns(&connection);
    connection
        .execute_batch(
            "PRAGMA user_version=5; DROP TABLE filename_aliases;
         DELETE FROM asset_tags WHERE tag_id='arp';
         DELETE FROM tags WHERE id='arp';
         UPDATE descriptors SET sample_class='one-shot',class_source='default'
             WHERE asset_id IN (SELECT id FROM assets WHERE filename='kaire 1.wav');",
        )
        .unwrap();
    catalog.initialize().unwrap();

    let rows = catalog
        .search(&Search {
            tag_groups: vec![vec!["bas".into()], vec!["arpe".into()]],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].filename, "BassArp.wav");
    assert!(
        rows[0]
            .tags
            .iter()
            .any(|tag| tag.id == "arp" && tag.provenance == "filename")
    );

    let rows = catalog
        .search(&Search {
            tag_groups: vec![vec!["kick".into()]],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sample_class.as_deref(), Some("one-shot"));
    let rows = catalog
        .search(&Search {
            reject_tags: vec!["kick".into()],
            sample_class: Some("loop".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, phrase.id);
}

#[test]
fn untagged_analysis_gains_content_tags_without_overriding_manual_rejection() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    wav(&root.join("a.wav"), 16000, 16000, 1, |_, _| 0, &[]);
    tone(&root.join("b.wav"), 220.0);
    tone(&root.join("c.wav"), 220.0);
    let db = temp.path().join("catalog.sqlite");
    let catalog = Catalog::new(&db);
    catalog.index(&root, IndexOptions::default()).unwrap();
    let search = |text: &str| {
        catalog
            .search(&Search {
                text: text.into(),
                ..Default::default()
            })
            .unwrap()
    };
    assert_eq!(search("silent")[0].filename, "a.wav");

    let rejected = search("c.wav")[0].id;
    catalog.set_tag(rejected, "short", Some(false)).unwrap();
    let connection = Connection::open(&db).unwrap();
    drop_flp_columns(&connection);
    connection.execute_batch(
        "PRAGMA user_version=6; DROP TABLE filename_aliases;
         DELETE FROM asset_tags WHERE state='automatic';
         UPDATE media SET frames=rate WHERE asset_id IN (SELECT id FROM assets WHERE filename='b.wav');",
    ).unwrap();
    catalog.initialize().unwrap();

    let silent = search("silent");
    assert_eq!(silent.len(), 1);
    assert_eq!(silent[0].filename, "a.wav");
    assert_eq!(silent[0].tags[0].id, "silent");
    let medium = search("medium length");
    assert_eq!(medium.len(), 1);
    assert_eq!(medium[0].filename, "b.wav");
    assert!(search("c.wav")[0].tags.is_empty());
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
    fs::write(root.join("broken.wav"), b"unrecognized audio format").unwrap();
    let catalog = Catalog::new(temp.path().join("catalog.sqlite"));
    let indexed = catalog.index(&root, IndexOptions::default()).unwrap();
    assert_eq!((indexed.decoded, indexed.failed), (4, 1));
    let rows = catalog
        .search(&Search {
            text: "kick".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        rows.iter()
            .find(|row| row.filename == "kick silence.wav")
            .unwrap()
            .tags
            .iter()
            .map(|tag| tag.id.as_str())
            .collect::<Vec<_>>(),
        ["silent"]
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
    let active = || {
        catalog
            .used_vocabulary()
            .unwrap()
            .into_iter()
            .map(|entry| entry.0)
            .collect::<Vec<_>>()
    };
    for id in ["snares", "outer", "inner"] {
        assert!(active().iter().any(|tag| tag == id));
    }
    catalog.set_library(3, Some(false), None).unwrap();
    assert!(active().iter().any(|tag| tag == "outer"));
    assert!(
        !active()
            .iter()
            .any(|tag| matches!(tag.as_str(), "snares" | "inner"))
    );
    catalog.set_library(3, Some(true), None).unwrap();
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

#[test]
fn filename_aliases_backfill_and_follow_future_scans_and_manual_rejections() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    for file in [
        "808-BD01.wav",
        "SD Room.wav",
        "CLP_07.wav",
        "CY - Marker #100.wav",
        "Bookmarker A.wav",
        "big thump 02.wav",
    ] {
        tone(&root.join(file), 220.0);
    }
    let path = temp.path().join("catalog.sqlite");
    let catalog = Catalog::new(&path);
    catalog.index(&root, IndexOptions::default()).unwrap();
    catalog.define_tag("marker", false).unwrap();
    let filtered = |tag: &str| {
        catalog
            .search(&Search {
                tag_groups: vec![vec![tag.into()]],
                ..Default::default()
            })
            .unwrap()
    };
    assert_eq!(filtered("marker").len(), 1);
    let id = filtered("marker")[0].id;
    let connection = Connection::open(&path).unwrap();
    drop_flp_columns(&connection);
    connection.execute_batch(
        "DROP TABLE filename_aliases; DELETE FROM asset_tags WHERE provenance='filename-rule'
          OR (provenance='filename' AND tag_id IN ('kicks','snares','claps')); PRAGMA user_version=7;"
    ).unwrap();
    catalog.initialize().unwrap();
    for (tag, filename) in [
        ("kicks", "808-BD01.wav"),
        ("snares", "SD Room.wav"),
        ("claps", "CLP_07.wav"),
        ("marker", "CY - Marker #100.wav"),
    ] {
        assert_eq!(filtered(tag)[0].filename, filename);
    }
    assert_eq!(
        catalog.set_filename_aliases("kicks", "BIG thump").unwrap(),
        1
    );
    assert_eq!(filtered("kicks").len(), 2);
    catalog.set_tag(id, "marker", Some(false)).unwrap();
    tone(&root.join("Marker09.wav"), 240.0);
    catalog.index(&root, IndexOptions::default()).unwrap();
    let rows = filtered("marker");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].filename, "Marker09.wav");
    catalog.set_filename_aliases("kicks", "").unwrap();
    assert_eq!(filtered("kicks").len(), 1);
    assert_eq!(catalog.diagnostics().unwrap().foreign_key_errors, 0);
}

#[test]
fn existing_library_gets_fl_tags_and_project_tempo_without_decoding_again() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("samples");
    fs::create_dir(&root).unwrap();
    tone(&root.join("loop 99bpm.wav"), 120.0);
    let catalog = Catalog::new(temp.path().join("db.sqlite"));
    catalog.index(&root, IndexOptions::default()).unwrap();
    let row = || catalog.search(&Search::default()).unwrap().remove(0);
    assert!(row().fl_studio.is_none());
    // Simulate a catalog indexed before automatic FL Studio discovery.
    Connection::open(catalog.path())
        .unwrap()
        .execute("DELETE FROM settings WHERE key LIKE 'fl-projects-v2-%'", [])
        .unwrap();
    let file = root.join("Kick session.flp");
    modern_flp(&file, 143, None);
    assert_eq!(
        catalog
            .refresh_fl_projects(false, &|| false, &|_, _, _| {})
            .unwrap(),
        1
    );
    assert_eq!(
        catalog
            .refresh_fl_projects(false, &|| false, &|_, _, _| {})
            .unwrap(),
        0
    );
    let first = row();
    assert_eq!(first.bpm, Some(143.0));
    assert!(first.fl_studio.is_some());
    assert!(first.tags.iter().any(|tag| tag.label == "FLS"));
    assert!(
        first
            .tags
            .iter()
            .any(|tag| tag.id == "kicks" && tag.provenance == "fl-studio")
    );
    catalog
        .set_user(first.id, None, None, None, Some(120.0), None)
        .unwrap();
    assert_eq!(row().bpm, Some(120.0));
    assert_eq!(row().fl_project_bpm, Some(143.0));
    catalog.set_tag(first.id, "kicks", Some(false)).unwrap();
    catalog
        .refresh_fl_projects(true, &|| false, &|_, _, _| {})
        .unwrap();
    assert!(!row().tags.iter().any(|tag| tag.id == "kicks"));
    fs::remove_file(file).unwrap();
    assert_eq!(
        catalog
            .index(&root, IndexOptions::default())
            .unwrap()
            .decoded,
        0
    );
    assert!(row().fl_studio.is_none());
    assert!(
        row()
            .tags
            .iter()
            .all(|tag| tag.id != "fls" && tag.provenance != "fl-studio")
    );
}

#[test]
fn user_tags_travel_with_case_category_and_aliases_without_local_assignments() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("samples");
    fs::create_dir(&root).unwrap();
    tone(&root.join("demo.wav"), 120.0);
    let source = Catalog::new(temp.path().join("source.sqlite"));
    source.index(&root, IndexOptions::default()).unwrap();
    let id = source.search(&Search::default()).unwrap()[0].id;
    source
        .edit_tags_in_group(&[id], "Beat Box; Ąžuolas, Kicks", "", true)
        .unwrap();
    source
        .edit_tags_in_group(&[id], "Beat Box; LoFi", "", false)
        .unwrap();
    let tags = source.tags(id).unwrap();
    assert!(
        tags.iter()
            .any(|t| t.label == "Beat Box" && t.group == "instrument")
    );
    assert!(
        tags.iter()
            .any(|t| t.label == "LoFi" && t.group == "character")
    );
    source
        .set_filename_aliases("beat box", "beatbox, bb")
        .unwrap();
    let file = temp.path().join("user.json");
    assert_eq!(source.export_user_tags(&file).unwrap(), 3);
    let json = fs::read_to_string(&file).unwrap();
    assert!(!json.contains("demo.wav") && !json.contains("FLS") && !json.contains("Kicks"));
    let target = Catalog::new(temp.path().join("target.sqlite"));
    target.index(&root, IndexOptions::default()).unwrap();
    target.define_tag("LOFI", true).unwrap();
    assert_eq!(target.import_user_tags(&file).unwrap(), (2, 1));
    assert_eq!(target.import_user_tags(&file).unwrap(), (0, 3));
    assert_eq!(
        target.filename_aliases().unwrap()["beat box"],
        ["bb", "beatbox"]
    );
    let id = target.search(&Search::default()).unwrap()[0].id;
    assert!(
        !target
            .tags(id)
            .unwrap()
            .iter()
            .any(|t| t.label == "Beat Box")
    );
    target
        .edit_tags(&[id], "beat box, ąžuolas, lofi", "")
        .unwrap();
    let tags = target.tags(id).unwrap();
    assert!(
        tags.iter()
            .any(|t| t.label == "Beat Box" && t.group == "instrument")
    );
    assert!(
        tags.iter()
            .any(|t| t.label == "Ąžuolas" && t.group == "instrument")
    );
    assert!(
        tags.iter()
            .any(|t| t.label == "LOFI" && t.group == "instrument")
    );
}

#[test]
fn settings_wait_for_a_busy_catalog_writer() {
    let temp = tempdir().unwrap();
    let db = Catalog::new(temp.path().join("settings.sqlite"));
    db.initialize().unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(db.path().with_added_extension("writer.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        drop(lock);
    });
    let value = serde_json::json!({"analysis_workers":2});
    db.set_setting("test", 1, &value).unwrap();
    release.join().unwrap();
    assert_eq!(db.setting("test").unwrap(), Some((1, value)));
}

#[test]
fn rebuilding_a_waveform_allows_workspace_saves_during_decode() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("samples");
    fs::create_dir(&root).unwrap();
    tone(&root.join("preview.wav"), 220.0);
    let db = Catalog::new(temp.path().join("test.sqlite"));
    db.index(&root, IndexOptions::default()).unwrap();
    let id = db.search(&Search::default()).unwrap()[0].id;
    let saved = std::cell::Cell::new(false);
    db.rebuild_peaks(id, 1024 * 1024, &|| {
        if !saved.replace(true) {
            db.set_setting("test", 1, &serde_json::json!(true)).unwrap();
        }
        false
    })
    .unwrap();
    assert!(saved.get());
    assert_eq!(db.peak_tile(id, 0, 0, 1).unwrap().bins.len(), 1);
}
