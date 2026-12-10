-- The daily cron deletes reply addresses by `created` (#491).
CREATE INDEX replies_created ON replies (created);
-- Feedback reports accepted per UTC day, for the global daily cap (#491). Counts only.
CREATE TABLE feedback_daily (
	day TEXT PRIMARY KEY,
	n INTEGER NOT NULL DEFAULT 0
);
