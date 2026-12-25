// The features as they stand when the site builds: releases from GitHub, the rest from the board.
import { loadBoard } from './board'
import { resolveFeatures } from './features'
import { getReleases } from './releaseCollection'

// The board is optional: without it (offline, or the API is down) each entry's own state counts.
const board = loadBoard(AbortSignal.timeout(5000)).catch(() => {
	console.warn(
		'Features: the board did not load, using the states in features.ts'
	)
	return undefined
})

export async function getFeatures() {
	const versions = (await getReleases()).map((r) => r.version)
	return resolveFeatures(versions, await board)
}
