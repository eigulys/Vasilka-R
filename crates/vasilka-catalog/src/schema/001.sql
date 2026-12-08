CREATE TABLE revisions (
    domain TEXT PRIMARY KEY, revision INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO revisions(domain) VALUES ('browse'),('features'),('settings'),('versions');

CREATE TABLE libraries (
    id INTEGER PRIMARY KEY, root_key BLOB NOT NULL UNIQUE, root BLOB NOT NULL,
    display_path TEXT NOT NULL, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
    position INTEGER NOT NULL, online INTEGER, epoch INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE folders (
    id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL REFERENCES libraries ON DELETE CASCADE,
    parent_id INTEGER REFERENCES folders ON DELETE CASCADE, path_key BLOB NOT NULL,
    relative_path BLOB NOT NULL, display_path TEXT NOT NULL, depth INTEGER NOT NULL,
    position INTEGER NOT NULL DEFAULT 0, asset_count INTEGER NOT NULL DEFAULT 0,
    UNIQUE(library_id,path_key), UNIQUE(library_id,id)
) STRICT;
CREATE INDEX folder_order ON folders(library_id,parent_id,position,id);
CREATE TABLE exclusions (
    library_id INTEGER NOT NULL REFERENCES libraries ON DELETE CASCADE, path_key BLOB NOT NULL,
    path BLOB NOT NULL, PRIMARY KEY(library_id,path_key)
) STRICT;
CREATE TABLE folder_preferences (
    path_key BLOB PRIMARY KEY, path BLOB NOT NULL, favorite_added REAL, color TEXT, main INTEGER
) STRICT;
CREATE TABLE assets (
    id INTEGER PRIMARY KEY, path_key BLOB NOT NULL UNIQUE, path BLOB NOT NULL,
    display_path TEXT NOT NULL, filename TEXT NOT NULL, file_identity BLOB,
    size INTEGER, mtime_ns INTEGER, generation INTEGER NOT NULL DEFAULT 1,
    added REAL NOT NULL, missing INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX asset_identity ON assets(file_identity) WHERE file_identity IS NOT NULL;
CREATE TABLE library_assets (
    library_id INTEGER NOT NULL REFERENCES libraries ON DELETE CASCADE,
    asset_id INTEGER NOT NULL REFERENCES assets ON DELETE CASCADE,
    folder_id INTEGER, seen_epoch INTEGER NOT NULL DEFAULT 0, missing INTEGER NOT NULL DEFAULT 0,
    excluded INTEGER NOT NULL DEFAULT 0, legacy_sample_id INTEGER UNIQUE,
    legacy_user TEXT CHECK (legacy_user IS NULL OR json_valid(legacy_user)),
    PRIMARY KEY(library_id,asset_id),
    FOREIGN KEY(library_id,folder_id) REFERENCES folders(library_id,id)
) STRICT;
CREATE INDEX membership_asset ON library_assets(asset_id,library_id);
CREATE INDEX membership_folder ON library_assets(library_id,folder_id,missing,excluded,asset_id);
CREATE TABLE asset_user (
    asset_id INTEGER PRIMARY KEY REFERENCES assets ON DELETE CASCADE, favorite INTEGER,
    favorite_added REAL, hidden INTEGER, sample_class TEXT, bpm REAL, midi REAL,
    overrides TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(overrides))
) STRICT;
CREATE TABLE settings (
    key TEXT PRIMARY KEY, version INTEGER NOT NULL, value TEXT NOT NULL CHECK(json_valid(value))
) STRICT;
CREATE TABLE projects (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, target BLOB,
    auto_export INTEGER NOT NULL, position INTEGER NOT NULL
) STRICT;
CREATE TABLE project_items (
    id INTEGER PRIMARY KEY, project_id INTEGER NOT NULL REFERENCES projects ON DELETE CASCADE,
    parent_id INTEGER, kind TEXT NOT NULL CHECK(kind IN ('folder','asset')),
    name TEXT NOT NULL, asset_id INTEGER REFERENCES assets ON DELETE SET NULL, source BLOB,
    color TEXT, position INTEGER NOT NULL, UNIQUE(project_id,id),
    FOREIGN KEY(project_id,parent_id) REFERENCES project_items(project_id,id) ON DELETE CASCADE
        DEFERRABLE INITIALLY DEFERRED, CHECK(id IS NOT parent_id)
) STRICT;
CREATE INDEX project_display_order ON project_items(project_id,parent_id,position,id);
CREATE TRIGGER project_no_insert_cycle AFTER INSERT ON project_items WHEN new.parent_id IS NOT NULL
BEGIN
    SELECT RAISE(ABORT,'project folder cycle') WHERE new.id IN (
        WITH RECURSIVE ancestors(id) AS (
            SELECT new.parent_id UNION SELECT i.parent_id FROM project_items i JOIN ancestors a ON i.id=a.id
        ) SELECT id FROM ancestors
    );
END;
CREATE TRIGGER project_no_update_cycle AFTER UPDATE OF parent_id ON project_items WHEN new.parent_id IS NOT NULL
BEGIN
    SELECT RAISE(ABORT,'project folder cycle') WHERE new.id IN (
        WITH RECURSIVE ancestors(id) AS (
            SELECT new.parent_id UNION SELECT i.parent_id FROM project_items i JOIN ancestors a ON i.id=a.id
        ) SELECT id FROM ancestors
    );
END;
CREATE TABLE project_export_options (
    project_id INTEGER PRIMARY KEY REFERENCES projects ON DELETE CASCADE,
    version INTEGER NOT NULL, options TEXT NOT NULL CHECK(json_valid(options))
) STRICT;
CREATE TABLE folder_export_options (
    item_id INTEGER PRIMARY KEY REFERENCES project_items ON DELETE CASCADE,
    version INTEGER NOT NULL, options TEXT NOT NULL CHECK(json_valid(options))
) STRICT;
CREATE TABLE versions (
    id INTEGER PRIMARY KEY, path BLOB NOT NULL, path_key BLOB NOT NULL UNIQUE,
    root_path BLOB NOT NULL, root_key BLOB NOT NULL, parent_path BLOB NOT NULL,
    asset_id INTEGER REFERENCES assets ON DELETE SET NULL,
    root_asset_id INTEGER REFERENCES assets ON DELETE SET NULL,
    parent_asset_id INTEGER REFERENCES assets ON DELETE SET NULL,
    version INTEGER NOT NULL, recipe_version INTEGER NOT NULL, recipe TEXT NOT NULL CHECK(json_valid(recipe)),
    created REAL NOT NULL, state TEXT NOT NULL, details TEXT CHECK(details IS NULL OR json_valid(details)),
    UNIQUE(root_key,version)
) STRICT;
CREATE TABLE file_operations (
    id INTEGER PRIMARY KEY, kind TEXT NOT NULL, state TEXT NOT NULL,
    source BLOB, target BLOB, details TEXT CHECK(details IS NULL OR json_valid(details))
) STRICT;
CREATE TABLE legacy_import (
    id INTEGER PRIMARY KEY CHECK(id=1), source BLOB NOT NULL, imported REAL NOT NULL,
    report TEXT NOT NULL CHECK(json_valid(report))
) STRICT;
