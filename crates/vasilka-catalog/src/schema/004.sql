CREATE TABLE project_grid_metadata (
    item_id INTEGER PRIMARY KEY REFERENCES project_items ON DELETE CASCADE,
    metadata TEXT NOT NULL CHECK(json_valid(metadata))
) STRICT;
