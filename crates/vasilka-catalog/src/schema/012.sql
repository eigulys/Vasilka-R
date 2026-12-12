CREATE TABLE IF NOT EXISTS empty_wave_assets (
    asset_id INTEGER PRIMARY KEY REFERENCES assets ON DELETE CASCADE
) STRICT;
INSERT OR IGNORE INTO empty_wave_assets(asset_id)
SELECT a.id FROM assets a
WHERE lower(substr(a.filename,-4))='.wav' AND (
    a.size=0 OR EXISTS (
        SELECT 1 FROM jobs j WHERE j.asset_id=a.id AND j.generation=a.generation
            AND j.stage='decode' AND j.state='failed'
            AND (instr(j.error,'wav: missing data chunk')>0 OR j.error='audio contains no frames in the requested range')
    )
);