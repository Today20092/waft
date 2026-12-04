-- Data the public repo's `board` workflow sends (issues for /ideas, stars and downloads for
-- /stats), so the Worker never calls GitHub's API from Cloudflare's shared addresses.
CREATE TABLE snapshot (
	key TEXT PRIMARY KEY,
	value TEXT NOT NULL,
	updated INTEGER NOT NULL
);
