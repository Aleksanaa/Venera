PRAGMA auto_vacuum=FULL;
CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    received_at TEXT NOT NULL,
    message TEXT NOT NULL,
    raw_message TEXT,
    journal_id TEXT,
    position TEXT,
    revision_target TEXT,
    attribution_position TEXT
);
CREATE UNIQUE INDEX events_history_identity ON events(journal_id,position);
CREATE TABLE history_checkpoints(journal_id TEXT PRIMARY KEY, position TEXT NOT NULL);
CREATE TABLE history_missing(
    id INTEGER PRIMARY KEY, journal_id TEXT NOT NULL, received_at TEXT NOT NULL,
    first TEXT NOT NULL, last TEXT NOT NULL
);
CREATE TRIGGER record_history_missing AFTER INSERT ON events
    WHEN NEW.journal_id IS NOT NULL AND NEW.position IS NULL AND NEW.raw_message IS NULL
        AND json_extract(NEW.message,'$.reason')='retention_expired'
    BEGIN
        INSERT INTO history_missing(id,journal_id,received_at,first,last) VALUES(
            NEW.id,NEW.journal_id,NEW.received_at,json_extract(NEW.message,'$.first_position'),
            json_extract(NEW.message,'$.last_position')
        );
    END;
