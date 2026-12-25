// Releases come from GitHub: once when the site builds (the `releases` content collection in
// src/content.config.ts) and again in the browser, so download links follow a new release
// before the next deploy. A release's user-facing notes are the "- " bullets under its
// "## What's new" and "## Fixes" headings; the rest is for developers. No astro: imports here,
// so `node --test` and client scripts can use this file too.
import {
	noteParts,
	parseFixes,
	parseNotes,
} from '../../../src/lib/release-notes.ts'
import { site } from './site.ts'

// The app's What's new sheet reads release notes with the same parser.
export { noteParts, parseFixes, parseNotes }

export type Platform = 'windows' | 'macos' | 'linux' | 'android'

/** Which release file each platform's download button points at. */
export const assetFor: Record<Platform, (name: string) => boolean> = {
	windows: (n) => n.endsWith('-setup.exe'),
	macos: (n) => n.endsWith('.dmg'),
	linux: (n) => n.endsWith('.AppImage'),
	android: (n) => n.endsWith('.apk'),
}

export interface Release {
	version: string
	url: string
	date: Date
	prerelease: boolean
	notes: string[]
	fixes: string[]
	/** Direct file URL per platform; missing when the release has no such file. */
	downloads: Partial<Record<Platform, string>>
}

export interface GitHubRelease {
	tag_name: string
	html_url: string
	published_at: string | null
	prerelease: boolean
	draft: boolean
	body: string | null
	assets: { name: string; browser_download_url: string }[]
}

export function downloadsOf(
	assets: GitHubRelease['assets']
): Release['downloads'] {
	const out: Release['downloads'] = {}
	for (const [platform, match] of Object.entries(assetFor)) {
		const asset = assets.find((a) => match(a.name))
		if (asset) out[platform as Platform] = asset.browser_download_url
	}
	return out
}

/** A release worth pointing a download button at: one with a platform installer, not just any file. */
export const hasDownloads = (downloads: Release['downloads']) =>
	Object.keys(downloads).length > 0

/** The list, not /latest: /latest skips pre-releases, and the first builds are release candidates. */
export const releasesApi = `${site.releases.replace('github.com/', 'api.github.com/repos/')}`

export async function fetchReleases(token?: string): Promise<Release[]> {
	const res = await fetch(`${releasesApi}?per_page=100`, {
		headers: {
			Accept: 'application/vnd.github+json',
			...(token ? { Authorization: `Bearer ${token}` } : {}),
		},
	})
	// Fail the build rather than publish an empty page.
	if (!res.ok)
		throw new Error(`GitHub releases: ${res.status} ${res.statusText}`)
	const releases = (await res.json()) as GitHubRelease[]
	return releases
		.filter((r) => !r.draft && r.published_at)
		.map((r) => ({
			version: r.tag_name.replace(/^v/, ''),
			url: r.html_url,
			date: new Date(r.published_at as string),
			prerelease: r.prerelease,
			notes: parseNotes(r.body ?? ''),
			fixes: parseFixes(r.body ?? ''),
			downloads: downloadsOf(r.assets),
		}))
}
