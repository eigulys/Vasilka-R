CREATE TABLE filename_aliases (
    tag_id TEXT NOT NULL REFERENCES tags ON DELETE CASCADE,
    term TEXT NOT NULL,
    PRIMARY KEY (tag_id, term)
) STRICT;
