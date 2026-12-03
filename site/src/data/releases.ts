// Releases come from GitHub when the site builds. A release's user-facing notes are the
// "- " bullets under a "## What's new" heading in its body; the rest is for developers.
import { site } from './site.ts'

export interface Release {
	version: string
	url: string
	date: Date
	prerelease: boolean
	notes: string[]
}

export function parseNotes(body: string): string[] {
	const section =
		body.split(/^## /m).find((part) => /^What.s new\b/i.test(part)) ?? ''
	return section
		.split(/\r?\n/)
		.filter((line) => line.startsWith('- '))
		.map((line) => line.slice(2).trim())
}

interface GitHubRelease {
	tag_name: string
	html_url: string
	published_at: string | null
	prerelease: boolean
	draft: boolean
	body: string | null
}

export async function getReleases(): Promise<Release[]> {
	const repo = new URL(site.repo).pathname.slice(1)
	const token = process.env.GITHUB_TOKEN
	const res = await fetch(
		`https://api.github.com/repos/${repo}/releases?per_page=30`,
		{
			headers: {
				Accept: 'application/vnd.github+json',
				...(token ? { Authorization: `Bearer ${token}` } : {}),
			},
		}
	)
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
		}))
}
