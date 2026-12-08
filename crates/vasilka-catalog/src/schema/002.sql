CREATE TABLE media (
    asset_id INTEGER PRIMARY KEY REFERENCES assets ON DELETE CASCADE, generation INTEGER NOT NULL,
    frames INTEGER, duration_source TEXT NOT NULL, rate INTEGER NOT NULL, channels INTEGER NOT NULL,
    channel_layout TEXT, bits INTEGER, codec TEXT NOT NULL, decoder TEXT NOT NULL,
    delay INTEGER, padding INTEGER, loop_start INTEGER, loop_end INTEGER, unity_midi INTEGER,
    cues TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(cues))
) STRICT;
CREATE TABLE descriptors (
    asset_id INTEGER PRIMARY KEY REFERENCES assets ON DELETE CASCADE, generation INTEGER NOT NULL,
    revision TEXT NOT NULL, analyzed_frames INTEGER, peak REAL, rms REAL, crest REAL,
    brightness REAL, harmonicity REAL, noisiness REAL, flatness REAL,
    frequency REAL, midi REAL, cents REAL, pitch_confidence REAL, pitch_source TEXT,
    bpm REAL, bpm_confidence REAL, bpm_source TEXT, sample_class TEXT, class_source TEXT,
    stated_bpm REAL, folder_bpm REAL, stated_midi INTEGER, pitch_class INTEGER
) STRICT;
CREATE INDEX descriptor_class ON descriptors(sample_class,asset_id);
CREATE INDEX descriptor_bpm ON descriptors(bpm,asset_id);
CREATE TABLE features (
    asset_id INTEGER NOT NULL REFERENCES assets ON DELETE CASCADE, generation INTEGER NOT NULL,
    version TEXT NOT NULL, model TEXT NOT NULL DEFAULT '', dimensions TEXT NOT NULL,
    vector BLOB NOT NULL CHECK(length(vector)%4=0), PRIMARY KEY(asset_id,version,model)
) STRICT;
CREATE INDEX feature_groups ON features(version,model,asset_id);
CREATE TABLE hashes (
    asset_id INTEGER NOT NULL REFERENCES assets ON DELETE CASCADE, generation INTEGER NOT NULL,
    kind TEXT NOT NULL, version TEXT NOT NULL, value TEXT NOT NULL, coverage INTEGER,
    PRIMARY KEY(asset_id,kind,version)
) STRICT;
CREATE INDEX duplicate_hash ON hashes(kind,version,value);
CREATE TABLE peak_artifacts (
    asset_id INTEGER PRIMARY KEY REFERENCES assets ON DELETE CASCADE, generation INTEGER NOT NULL,
    format INTEGER NOT NULL, file TEXT NOT NULL UNIQUE, size INTEGER NOT NULL,
    checksum TEXT NOT NULL, frames INTEGER NOT NULL, created REAL NOT NULL
) STRICT;
CREATE TABLE jobs (
    asset_id INTEGER NOT NULL REFERENCES assets ON DELETE CASCADE, generation INTEGER NOT NULL,
    stage TEXT NOT NULL, signature TEXT NOT NULL, state TEXT NOT NULL
        CHECK(state IN ('pending','running','ready','failed','stale')),
    attempts INTEGER NOT NULL DEFAULT 0, error TEXT, updated REAL NOT NULL,
    PRIMARY KEY(asset_id,generation,stage,signature)
) STRICT;
CREATE INDEX job_queue ON jobs(stage,state,asset_id);
CREATE TABLE tags (
    id TEXT PRIMARY KEY, label TEXT NOT NULL, tag_group TEXT NOT NULL, vocabulary TEXT NOT NULL
) STRICT;
CREATE TABLE asset_tags (
    asset_id INTEGER NOT NULL REFERENCES assets ON DELETE CASCADE, tag_id TEXT NOT NULL REFERENCES tags,
    provenance TEXT NOT NULL, score REAL, state TEXT NOT NULL
        CHECK(state IN ('automatic','add','reject')), generation INTEGER,
    PRIMARY KEY(asset_id,tag_id,provenance,state)
) STRICT;
CREATE INDEX tag_assets ON asset_tags(tag_id,asset_id);
CREATE TABLE search_docs (
    asset_id INTEGER PRIMARY KEY REFERENCES assets ON DELETE CASCADE, text TEXT NOT NULL
) STRICT;
CREATE VIRTUAL TABLE search_fts USING fts5(text, content='search_docs', content_rowid='asset_id',
    tokenize='trigram case_sensitive 1');
CREATE TRIGGER search_insert AFTER INSERT ON search_docs BEGIN
    INSERT INTO search_fts(rowid,text) VALUES (new.asset_id,new.text);
END;
CREATE TRIGGER search_delete AFTER DELETE ON search_docs BEGIN
    INSERT INTO search_fts(search_fts,rowid,text) VALUES ('delete',old.asset_id,old.text);
END;
CREATE TRIGGER search_update AFTER UPDATE OF text ON search_docs WHEN new.text<>old.text BEGIN
    INSERT INTO search_fts(search_fts,rowid,text) VALUES ('delete',old.asset_id,old.text);
    INSERT INTO search_fts(rowid,text) VALUES (new.asset_id,new.text);
END;
CREATE TABLE legacy_analysis (
    legacy_sample_id INTEGER PRIMARY KEY REFERENCES library_assets(legacy_sample_id) ON DELETE CASCADE,
    data TEXT NOT NULL CHECK(json_valid(data))
) STRICT;
