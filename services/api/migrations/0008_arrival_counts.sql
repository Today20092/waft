-- How often and how fast sends through the Outbox arrive (#325): confirmed within a minute, an
-- hour, a day and a week (each includes the ones before it), not confirmed within 7 days, and,
-- of all those, the ones a holder took. Counts only, like the rest of `daily`.
ALTER TABLE daily ADD COLUMN delivered_1m INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN delivered_1h INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN delivered_24h INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN delivered_7d INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN undelivered INTEGER NOT NULL DEFAULT 0;
ALTER TABLE daily ADD COLUMN via_holder INTEGER NOT NULL DEFAULT 0;
