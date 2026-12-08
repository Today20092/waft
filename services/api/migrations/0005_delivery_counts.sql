-- Why sends don't arrive: declines and network failures (both also in `failed`), sends a
-- holder delivered, sends handed to a holder because the contact couldn't be reached, and
-- queued sends that waited 7 days. Counts only, like the rest of `daily`.
ALTER TABLE daily ADD COLUMN declined INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN failed_network INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN held INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN held_unreachable INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN stale INTEGER NOT NULL DEFAULT 0;
