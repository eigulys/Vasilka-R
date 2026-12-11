ALTER TABLE library_assets ADD COLUMN flp_bpm REAL;
ALTER TABLE library_assets ADD COLUMN flp_candidates TEXT;
ALTER TABLE library_assets ADD COLUMN flp_loop INTEGER NOT NULL DEFAULT 0;
