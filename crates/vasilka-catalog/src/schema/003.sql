CREATE TABLE membership_tags (
    library_id INTEGER NOT NULL, asset_id INTEGER NOT NULL,
    tag_id TEXT NOT NULL REFERENCES tags,
    generation INTEGER NOT NULL, PRIMARY KEY(library_id,asset_id,tag_id),
    FOREIGN KEY(library_id,asset_id) REFERENCES library_assets(library_id,asset_id) ON DELETE CASCADE
) STRICT;
CREATE INDEX membership_tag_asset ON membership_tags(asset_id,library_id,tag_id);
ALTER TABLE library_assets ADD COLUMN folder_bpm REAL;
ALTER TABLE library_assets ADD COLUMN context_generation INTEGER;
ALTER TABLE descriptors ADD COLUMN detected_bpm REAL;
ALTER TABLE descriptors ADD COLUMN detected_midi REAL;
ALTER TABLE descriptors ADD COLUMN analysis_rate INTEGER;
