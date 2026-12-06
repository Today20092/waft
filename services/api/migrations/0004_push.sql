-- Push wake-up (ADR 0016): a phone's push ID, the hash of its push key, and its FCM token.
-- `woken` is when it was last woken, for the once-a-minute limit. No IP addresses.
CREATE TABLE push (
	id TEXT PRIMARY KEY,
	key_hash TEXT NOT NULL,
	token TEXT NOT NULL,
	updated INTEGER NOT NULL,
	woken INTEGER NOT NULL DEFAULT 0
);
