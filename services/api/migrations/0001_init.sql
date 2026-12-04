-- Per-day totals from the app's anonymous daily count. One row per day, platform and version;
-- each ping adds to it. Nothing here identifies a device.
CREATE TABLE daily (
	day TEXT NOT NULL,
	platform TEXT NOT NULL,
	version TEXT NOT NULL,
	devices INTEGER NOT NULL DEFAULT 0,
	new_week INTEGER NOT NULL DEFAULT 0,
	ok INTEGER NOT NULL DEFAULT 0,
	failed INTEGER NOT NULL DEFAULT 0,
	direct INTEGER NOT NULL DEFAULT 0,
	relay INTEGER NOT NULL DEFAULT 0,
	localsend INTEGER NOT NULL DEFAULT 0,
	wormhole INTEGER NOT NULL DEFAULT 0,
	bytes_direct INTEGER NOT NULL DEFAULT 0,
	bytes_relay INTEGER NOT NULL DEFAULT 0,
	PRIMARY KEY (day, platform, version)
);

-- Email addresses of people who asked to hear back, keyed by the token in their issue.
-- Deleted once the email is sent, or after a year.
CREATE TABLE replies (
	token TEXT PRIMARY KEY,
	email TEXT NOT NULL,
	created INTEGER NOT NULL
);
