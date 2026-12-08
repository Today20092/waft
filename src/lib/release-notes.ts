// Release notes for people: the "- " bullets under a "## What's new" heading in a
// GitHub release body; the rest is for developers. The app's What's new sheet and
// usewaft.app/whats-new both read them through here. No app imports, so the site's
// `node --test` can load this file too.

export interface GitHubReleaseNotes {
	tag_name: string
	prerelease: boolean
	draft: boolean
	published_at: string | null
	body: string | null
}

export interface ReleaseNotes {
	version: string
	date: Date
	prerelease: boolean
	notes: string[]
}

export const RELEASES_API =
	'https://api.github.com/repos/Today20092/waft/releases'

export function parseNotes(body: string): string[] {
	const section =
		body.split(/^## /m).find((part) => /^What.s new\b/i.test(part)) ?? ''
	return section
		.split(/\r?\n/)
		.filter((line) => line.startsWith('- '))
		.map((line) => line.slice(2).trim())
}

/**
 * The releases worth showing someone on `current`, newest first: previews only
 * to someone already on one, and only releases that say what's new.
 */
export function pickReleases(
	releases: GitHubReleaseNotes[],
	current: string,
	limit = 5
): ReleaseNotes[] {
	const onPreview = current.includes('-')
	return releases
		.filter((r) => !r.draft && r.published_at && (onPreview || !r.prerelease))
		.map((r) => ({
			version: r.tag_name.replace(/^v/, ''),
			date: new Date(r.published_at as string),
			prerelease: r.prerelease,
			notes: parseNotes(r.body ?? ''),
		}))
		.filter((r) => r.notes.length > 0)
		.slice(0, limit)
}

/** GitHub lists releases newest first; 100 (its maximum) still reaches a stable release after a long run of previews. */
export async function fetchReleaseNotes(
	current: string
): Promise<ReleaseNotes[]> {
	const res = await fetch(`${RELEASES_API}?per_page=100`, {
		headers: { Accept: 'application/vnd.github+json' },
	})
	if (!res.ok) throw new Error(`GitHub releases: ${res.status}`)
	return pickReleases((await res.json()) as GitHubReleaseNotes[], current)
}
