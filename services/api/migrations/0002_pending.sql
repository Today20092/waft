-- Reports waiting for the inbox repo's workflow to file them, used while the Worker has no
-- GitHub token of its own (docs/feedback.md). Rows are deleted once filed.
CREATE TABLE pending (
	id INTEGER PRIMARY KEY AUTOINCREMENT,
	issue TEXT NOT NULL,
	created INTEGER NOT NULL
);
