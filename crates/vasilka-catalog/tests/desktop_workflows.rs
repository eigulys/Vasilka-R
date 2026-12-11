use std::{fs, path::Path};

use serde_json::{Value, json};
use vasilka_catalog::{Catalog, ProjectChange, Search, save_wav};
use vasilka_media::{Clip, Cue, Encoding, WaveMarkers, wave_markers};

fn fixture(path: &Path) -> Vec<u8> {
    let clip = Clip {
        data: (0..600)
            .flat_map(|frame| {
                let value = (frame as f32 * 0.17).sin() * 0.45;
                [value, -value * 0.8]
            })
            .collect(),
        rate: 48000,
        channels: 2,
        markers: WaveMarkers {
            forward_loop: Some((150, 500)),
            unity_midi: Some(43),
            cues: vec![Cue {
                id: 42,
                frame: 220,
                label: Some("Žymė".into()),
            }],
        },
    };
    save_wav(path, &clip, Encoding::Pcm24).unwrap();
    fs::read(path).unwrap()
}

fn run(catalog: &Catalog, change: ProjectChange) -> i64 {
    catalog.change_project(change).unwrap().0
}

#[test]
fn project_roundtrip_preserves_hierarchy_and_reuses_identical_collisions() {
    let temp = tempfile::tempdir().unwrap();
    let db = Catalog::new(temp.path().join("catalog.sqlite"));
    db.initialize().unwrap();
    let path = temp.path().join("kick.wav");
    let original = fixture(&path);
    let id = run(&db, ProjectChange::Create("Set".into()));
    run(&db, ProjectChange::AddFolder(id, None, "Kicks".into()));
    let folder = db.projects().unwrap()[0].items[0].id;
    run(
        &db,
        ProjectChange::AddFiles(id, Some(folder), vec![path.clone(), path.clone()]),
    );
    let references = db.projects().unwrap();
    let child = references[0]
        .items
        .iter()
        .find(|row| row.parent_id == Some(folder))
        .unwrap()
        .id;
    assert!(
        db.change_project(ProjectChange::Move(id, folder, Some(child)))
            .is_err()
    );
    assert!(
        db.change_project(ProjectChange::Move(id, folder, Some(folder)))
            .is_err()
    );
    assert!(
        db.change_project(ProjectChange::AddFolder(id, None, "LPT1".into()))
            .is_err()
    );
    let out = temp.path().join("portable");
    fs::create_dir_all(out.join("Kicks")).unwrap();
    fs::write(out.join("Kicks/kick.wav"), b"existing").unwrap();
    for _ in 0..2 {
        run(&db, ProjectChange::Export(id, Some(out.clone())));
    }
    assert_eq!(fs::read(out.join("Kicks/kick.wav")).unwrap(), b"existing");
    assert_eq!(fs::read(out.join("Kicks/kick_2.wav")).unwrap(), original);
    assert_eq!(fs::read(out.join("Kicks/kick_3.wav")).unwrap(), original);
    assert_eq!(fs::read_dir(out.join("Kicks")).unwrap().count(), 3);
    let manifest = out.join("project.json");
    let portable: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(portable["version"], 1);
    let imported = run(&db, ProjectChange::Import(manifest));
    let record = db
        .projects()
        .unwrap()
        .into_iter()
        .find(|p| p.id == imported)
        .unwrap();
    let folder = record
        .items
        .iter()
        .find(|item| item.source.is_none())
        .unwrap();
    assert_eq!(
        record
            .items
            .iter()
            .filter(|item| item.parent_id == Some(folder.id))
            .count(),
        2
    );
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn grid_has_power_of_two_slots_and_import_preserves_its_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let db = Catalog::new(temp.path().join("catalog.sqlite"));
    db.initialize().unwrap();
    let source = temp.path().join("hit.wav");
    fixture(&source);
    let project = run(&db, ProjectChange::Create("Hits".into()));
    run(
        &db,
        ProjectChange::AddFiles(project, None, vec![source.clone(), source]),
    );
    run(
        &db,
        ProjectChange::Configure(
            project,
            "Hits".into(),
            None,
            false,
            json!({"grid":true}).as_object().unwrap().clone(),
        ),
    );
    let out = temp.path().join("export");
    run(&db, ProjectChange::Export(project, Some(out.clone())));
    let rendered = out.join("Hits_grid.wav");
    let clip = Clip::load(&rendered).unwrap();
    assert_eq!(clip.frames(), 4 * (600 + 96));
    assert_eq!((clip.channels, clip.rate), (1, 48000));
    assert_eq!(clip.markers.cues[1].frame, 696);
    let id = run(&db, ProjectChange::Import(out.join("project.json")));
    let imported = db
        .projects()
        .unwrap()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap();
    assert_eq!(imported.items.len(), 1);
    assert_eq!(imported.items[0].grid.as_ref().unwrap()["slots"], 4);
    let mut invalid: Value =
        serde_json::from_slice(&fs::read(out.join("project.json")).unwrap()).unwrap();
    invalid["items"][0]["source"] = json!("../hit.wav");
    fs::write(out.join("bad.json"), serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(
        db.change_project(ProjectChange::Import(out.join("bad.json")))
            .is_err()
    );
    assert_eq!(db.projects().unwrap().len(), 2);
}

#[test]
fn edits_keep_source_and_versions_monotonic_and_indexed() {
    let temp = tempfile::tempdir().unwrap();
    let db = Catalog::new(temp.path().join("catalog.sqlite"));
    db.initialize().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    let source = root.join("hit.wav");
    let original = fixture(&source);
    db.index_file(&source, Default::default()).unwrap();
    let row = db.search(&Search::default()).unwrap().pop().unwrap();
    db.set_user(row.id, Some(true), None, None, None, None)
        .unwrap();
    db.set_tag(row.id, "studio", Some(true)).unwrap();
    let mut clip = Clip::load(&source).unwrap();
    clip.crop(100..550);
    clip.reverse(100..400);
    assert_eq!(clip.markers.cues[0].frame, 379);
    let out = temp.path().join("versions");
    let recipe = json!({"bpm":120.0,"midi":43,"loop":[50,400]});
    let v1 = db
        .save_version(&source, &out, &clip, Encoding::Pcm16, &recipe)
        .unwrap();
    let v2 = db
        .save_version(&v1, &out, &clip, Encoding::Float32, &recipe)
        .unwrap();
    let rows = db.versions(&v2).unwrap();
    assert_eq!(
        rows.iter().map(|row| row.number).collect::<Vec<_>>(),
        [2, 1]
    );
    assert_eq!(rows[0].parent, v1.canonicalize().unwrap());
    assert_eq!(
        wave_markers(&v1).unwrap().cues[0].label.as_deref(),
        Some("Žymė")
    );
    assert_eq!(
        db.search(&Search {
            favorite: Some(true),
            ..Search::default()
        })
        .unwrap()
        .len(),
        3
    );
    assert_eq!(Clip::load(&v2).unwrap().frames(), 450);
    assert_eq!(fs::read(&source).unwrap(), original);
    assert!(save_wav(&source, &clip, Encoding::Pcm16).is_err());
}

#[test]
fn desktop_sort_keeps_page_ties_and_recoverable_rename_preserves_reference() {
    let temp = tempfile::tempdir().unwrap();
    let db = Catalog::new(temp.path().join("catalog.sqlite"));
    db.initialize().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    for name in ["Z.wav", "a.wav", "A second.wav"] {
        fixture(&root.join(name));
    }
    db.index(&root, Default::default()).unwrap();
    let mut query = Search {
        sort: Some((vasilka_catalog::Sort::Name, false)),
        limit: 1,
        ..Default::default()
    };
    let mut result = Vec::new();
    for _ in 0..3 {
        let row = db.search(&query).unwrap().pop().unwrap();
        query.after_id = row.id;
        result.push(row);
    }
    assert!(db.search(&query).unwrap().is_empty());
    assert_eq!(
        result
            .iter()
            .map(|row| row.filename.as_str())
            .collect::<Vec<_>>(),
        ["A second.wav", "a.wav", "Z.wav"]
    );
    let row = &result[0];
    let original = fs::read(&row.source).unwrap();
    let project = run(&db, ProjectChange::Create("Rename".into()));
    run(
        &db,
        ProjectChange::AddFiles(project, None, vec![row.source.clone()]),
    );
    assert!(db.rename_asset(row.id, "Z.wav").is_err());
    let renamed = db.rename_asset(row.id, "B.wav").unwrap();
    assert!(!row.source.exists());
    assert_eq!(fs::read(&renamed).unwrap(), original);
    assert_eq!(
        db.projects().unwrap()[0].items[0].source.as_ref(),
        Some(&renamed)
    );
    assert_eq!(
        db.search_asset(&Search::default(), row.id)
            .unwrap()
            .unwrap()
            .filename,
        "B.wav"
    );
    db.recover_renames().unwrap();
}

#[test]
fn project_folder_ignores_only_its_explicit_parent_option() {
    let temp = tempfile::tempdir().unwrap();
    let db = Catalog::new(temp.path().join("catalog.sqlite"));
    db.initialize().unwrap();
    let source = temp.path().join("hit.wav");
    fixture(&source);
    let project = run(&db, ProjectChange::Create("Inheritance".into()));
    run(
        &db,
        ProjectChange::AddFiles(project, None, vec![source.clone()]),
    );
    run(
        &db,
        ProjectChange::AddFolder(project, None, "Folder".into()),
    );
    let folder = db.projects().unwrap()[0]
        .items
        .iter()
        .find(|row| row.source.is_none())
        .unwrap()
        .id;
    run(
        &db,
        ProjectChange::AddFiles(project, Some(folder), vec![source]),
    );
    run(
        &db,
        ProjectChange::Configure(
            project,
            "Inheritance".into(),
            None,
            false,
            json!({"normalize":true,"channels":"mono"})
                .as_object()
                .unwrap()
                .clone(),
        ),
    );
    run(
        &db,
        ProjectChange::FolderOptions(
            project,
            folder,
            json!({"normalize":null}).as_object().unwrap().clone(),
        ),
    );
    let output = temp.path().join("out");
    run(&db, ProjectChange::Export(project, Some(output.clone())));
    let root = Clip::load(&output.join("hit.wav")).unwrap();
    let nested = Clip::load(&output.join("Folder/hit.wav")).unwrap();
    assert_eq!(root.channels, 1);
    assert_eq!(nested.channels, 1);
    assert!(root.data.iter().any(|sample| sample.abs() > 0.8));
    assert!(nested.data.iter().all(|sample| sample.abs() < 0.1));
    assert_eq!(
        wave_markers(&output.join("Folder/hit.wav"))
            .unwrap()
            .forward_loop,
        Some((150, 500))
    );
    let manifest: Value =
        serde_json::from_slice(&fs::read(output.join("project.json")).unwrap()).unwrap();
    assert_eq!(manifest["version"], 2);
    assert_eq!(
        manifest["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "Folder")
            .unwrap()["export_options"]["normalize"],
        Value::Null
    );
}

#[test]
fn custom_tags_and_synonyms_work_for_browse_and_random() {
    let temp = tempfile::tempdir().unwrap();
    let db = Catalog::new(temp.path().join("catalog.sqlite"));
    db.initialize().unwrap();
    let root = temp.path().join("samples");
    fs::create_dir(&root).unwrap();
    for name in ["impact.wav", "tick.wav", "wash.wav"] {
        fixture(&root.join(name));
    }
    db.index(&root, Default::default()).unwrap();
    let rows = db.search(&Search::default()).unwrap();
    db.define_tag("Violet", true).unwrap();
    assert!(
        db.vocabulary()
            .unwrap()
            .iter()
            .any(|entry| { entry == &("violet".into(), "Violet".into(), "instrument".into()) })
    );
    assert!(
        !db.used_vocabulary()
            .unwrap()
            .iter()
            .any(|entry| entry.0 == "violet")
    );
    for (name, tags) in [
        ("impact.wav", ["violet", "focused"]),
        ("tick.wav", ["green", "focused"]),
        ("wash.wav", ["violet", "wide"]),
    ] {
        let row = rows.iter().find(|row| row.filename == name).unwrap();
        for tag in tags {
            db.set_tag(row.id, tag, Some(true)).unwrap();
        }
    }
    assert!(
        db.used_vocabulary()
            .unwrap()
            .iter()
            .any(|entry| { entry == &("violet".into(), "Violet".into(), "instrument".into()) })
    );
    let mut query = Search {
        tag_groups: vec![
            vec!["violet".into(), "green".into()],
            vec!["focused".into()],
        ],
        ..Default::default()
    };
    assert_eq!(db.search(&query).unwrap().len(), 2);
    assert_eq!(
        db.keyword_suggestions().unwrap(),
        ["impact", "tick", "wash"]
    );
    db.set_search_synonyms(Some(vec![vec!["strike".into(), "impact".into()]]))
        .unwrap();
    query.text = "strike".into();
    query.limit = 1;
    query.after_id = i64::MAX;
    assert_eq!(
        db.random_asset(&query).unwrap().unwrap().filename,
        "impact.wav"
    );
    query.text = "\"strike\"".into();
    assert!(db.random_asset(&query).unwrap().is_none());
    db.set_search_synonyms(None).unwrap();
    assert!(db.search_synonyms().unwrap()[0].contains(&"kick".into()));

    for row in &rows {
        db.set_tag(row.id, "violet", Some(false)).unwrap();
    }
    assert!(
        !db.used_vocabulary()
            .unwrap()
            .iter()
            .any(|entry| entry.0 == "violet")
    );
    db.set_library(rows[0].library_id, Some(false), None)
        .unwrap();
    assert!(db.used_vocabulary().unwrap().is_empty());
}

#[test]
fn sorting_unknown_tempo_keeps_it_last_across_pages() {
    let temp = tempfile::tempdir().unwrap();
    let db = Catalog::new(temp.path().join("catalog.sqlite"));
    db.initialize().unwrap();
    let root = temp.path().join("samples");
    fs::create_dir(&root).unwrap();
    for name in ["fast.wav", "slow.wav", "shot.wav"] {
        fixture(&root.join(name));
    }
    db.index(&root, Default::default()).unwrap();
    for row in db.search(&Search::default()).unwrap() {
        if row.filename == "shot.wav" {
            db.set_user(row.id, None, None, Some("one-shot"), None, None)
                .unwrap();
        } else {
            let bpm = if row.filename == "fast.wav" {
                135.0
            } else {
                80.0
            };
            db.set_user(row.id, None, None, Some("loop"), Some(bpm), None)
                .unwrap();
        }
    }
    for (descending, expected) in [(true, [135.0, 80.0]), (false, [80.0, 135.0])] {
        let mut query = Search {
            sort: Some((vasilka_catalog::Sort::Bpm, descending)),
            limit: 1,
            ..Default::default()
        };
        for expected in [Some(expected[0]), Some(expected[1]), None] {
            let row = db.search(&query).unwrap().pop().unwrap();
            assert_eq!(row.bpm, expected);
            query.after_id = row.id;
        }
        assert!(db.search(&query).unwrap().is_empty());
    }
}
