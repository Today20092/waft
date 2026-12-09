import { defineCollection } from 'astro:content'
import { GITHUB_TOKEN } from 'astro:env/server'
import { z } from 'astro/zod'
import { fetchReleases } from './data/releases'

// GitHub Releases, read once per build. Newest first, as GitHub lists them.
const releases = defineCollection({
	loader: async () =>
		(await fetchReleases(GITHUB_TOKEN)).map((r, order) => ({
			id: r.version,
			order,
			...r,
		})),
	schema: z.object({
		version: z.string(),
		order: z.number(),
		url: z.url(),
		date: z.coerce.date(),
		prerelease: z.boolean(),
		notes: z.array(z.string()),
		fixes: z.array(z.string()),
		downloads: z.partialRecord(
			z.enum(['windows', 'macos', 'linux', 'android']),
			z.url()
		),
	}),
})

export const collections = { releases }
