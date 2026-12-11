INSERT INTO tags(id,label,tag_group,vocabulary) VALUES ('fls','FLS','custom','manual-v1')
ON CONFLICT(id) DO UPDATE SET label='FLS';
UPDATE library_assets SET flp_metadata='{"projects":[],"creation":null}'
WHERE flp_metadata IS NULL AND (flp_bpm IS NOT NULL OR flp_candidates IS NOT NULL);
INSERT OR IGNORE INTO membership_tags(library_id,asset_id,tag_id,generation)
SELECT m.library_id,m.asset_id,'fls',a.generation
FROM library_assets m JOIN assets a ON a.id=m.asset_id WHERE m.flp_metadata IS NOT NULL;
