// The `releases` content collection (src/content.config.ts), newest first.
import { getCollection } from 'astro:content'

export async function getReleases() {
	return (await getCollection('releases'))
		.map((e) => e.data)
		.sort((a, b) => a.order - b.order)
}

/** The newest release that has files to download. */
export async function getLatestRelease() {
	return (await getReleases()).find((r) => Object.keys(r.downloads).length > 0)
}

export const releaseDate = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'long',
	year: 'numeric',
	timeZone: 'UTC',
})
