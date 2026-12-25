// The `releases` content collection (src/content.config.ts), newest first.
import { getCollection } from 'astro:content'
import { hasDownloads } from './releases'

export async function getReleases() {
	return (await getCollection('releases'))
		.map((e) => e.data)
		.sort((a, b) => a.order - b.order)
}

/** The releases as a reader sees them: each stable one with the test versions that led to it.
 * Test versions newer than the last stable release stand on their own. */
export async function getTimeline() {
	const timeline: { release: Entry; tests: Entry[] }[] = []
	for (const release of await getReleases()) {
		const last = timeline.at(-1)
		if (release.prerelease && last && !last.release.prerelease)
			last.tests.push(release)
		else timeline.push({ release, tests: [] })
	}
	return timeline
}
type Entry = Awaited<ReturnType<typeof getReleases>>[number]

/** The newest release that has files to download. */
export async function getLatestRelease() {
	return (await getReleases()).find((r) => hasDownloads(r.downloads))
}

export const releaseDate = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'long',
	year: 'numeric',
	timeZone: 'UTC',
})
