-- Push wake-up (ADR 0016, #437): a push ID keeps its owner's key hash after its token is
-- dropped (unregister, or FCM calls the token gone), so a former Contact can't take the ID.
-- A NULL token means "registered, not wakeable". SQLite can't drop NOT NULL in place.
CREATE TABLE push_new (
	id TEXT PRIMARY KEY,
	key_hash TEXT NOT NULL,
	token TEXT,
	updated INTEGER NOT NULL,
	woken INTEGER NOT NULL DEFAULT 0
);
INSERT INTO push_new (id, key_hash, token, updated, woken)
	SELECT id, key_hash, token, updated, woken FROM push;
DROP TABLE push;
ALTER TABLE push_new RENAME TO push;
-- The daily cron deletes rows by `updated`.
CREATE INDEX push_updated ON push (updated);
