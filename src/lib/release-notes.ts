// Release notes for people: the "- " bullets under the "## What's new" and "## Fixes"
// headings in a GitHub release body; the rest is for developers. The app's What's new sheet and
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
	fixes: string[]
}

// Waft's own copy first (scripts/board-data.mjs keeps it current): GitHub allows each address
// 60 requests an hour, and a phone shares its address with many others.
const RELEASES_OWN = 'https://api.usewaft.app/releases'
const RELEASES_API = 'https://api.github.com/repos/Today20092/waft/releases'

function bullets(body: string, heading: RegExp): string[] {
	const section = body.split(/^## /m).find((part) => heading.test(part)) ?? ''
	return section
		.split(/\r?\n/)
		.filter((line) => line.startsWith('- '))
		.map((line) => line.slice(2).trim())
}

export const parseNotes = (body: string) => bullets(body, /^What.s new\b/i)
export const parseFixes = (body: string) => bullets(body, /^Fixes\b/i)

export interface NotePart {
	text: string
	kind?: 'bold' | 'code' | 'link'
	href?: string
}

/** A bullet's **bold**, `code` and [links](https://…); any other Markdown stays as written. */
export function noteParts(line: string): NotePart[] {
	const marks = /\*\*(.+?)\*\*|`([^`]+)`|\[([^\]]+)\]\((https:\/\/[^\s)]+)\)/g
	const parts: NotePart[] = []
	let end = 0
	for (const m of line.matchAll(marks)) {
		if (m.index > end) parts.push({ text: line.slice(end, m.index) })
		if (m[1]) parts.push({ text: m[1], kind: 'bold' })
		else if (m[2]) parts.push({ text: m[2], kind: 'code' })
		else parts.push({ text: m[3], kind: 'link', href: m[4] })
		end = m.index + m[0].length
	}
	if (end < line.length) parts.push({ text: line.slice(end) })
	return parts
}

/**
 * The releases worth showing someone on `current`, newest first: previews only
 * to someone already on one, and only releases that say what changed.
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
			fixes: parseFixes(r.body ?? ''),
		}))
		.filter((r) => r.notes.length > 0 || r.fixes.length > 0)
		.slice(0, limit)
}

/** Both list releases newest first; 100 (its maximum) still reaches a stable release after a long run of previews. */
export async function fetchReleaseNotes(
	current: string
): Promise<ReleaseNotes[]> {
	try {
		const own = await fetch(RELEASES_OWN)
		const list = own.ok ? ((await own.json()) as GitHubReleaseNotes[]) : []
		// Not there yet right after a release: GitHub has it.
		if (list.some((r) => r.tag_name === `v${current}`))
			return pickReleases(list, current)
	} catch {
		// GitHub may still answer.
	}
	const res = await fetch(`${RELEASES_API}?per_page=100`, {
		headers: { Accept: 'application/vnd.github+json' },
	})
	if (!res.ok) throw new Error(`GitHub releases: ${res.status}`)
	return pickReleases((await res.json()) as GitHubReleaseNotes[], current)
}
