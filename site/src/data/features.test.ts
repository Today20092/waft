import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { Board } from './board.ts'
import { placeSeeds, view } from './dandelion.ts'
import { entries, resolveFeatures } from './features.ts'

const emptyBoard: Board = {
	heard: [],
	planned: [],
	building: [],
	done: [],
	notDoing: [],
}
const card = (number: number) => ({ number, title: '', url: '', votes: 0 })

test('a feature ships when its version is published, and the board moves the others', () => {
	const list = [
		{ slug: 'a', name: '', text: '', group: 'own', since: '1.0.0' },
		{ slug: 'b', name: '', text: '', group: 'own', since: '1.1.0' },
		{ slug: 'c', name: '', text: '', group: 'own', issue: 7, state: 'planned' },
		{
			slug: 'd',
			name: '',
			text: '',
			group: 'own',
			issue: 8,
			state: 'building',
		},
	] as const
	const states = (board?: Board) =>
		resolveFeatures(['1.0.0', '1.1.0-rc.1'], board, [...list]).map(
			(f) => f.state
		)
	assert.deepEqual(states(), ['shipped', 'next', 'planned', 'building'])
	assert.deepEqual(
		states({ ...emptyBoard, building: [card(7)], heard: [card(8)] }),
		['shipped', 'next', 'building', 'idea']
	)
})

test('every entry has its own slug, a sentence, and either a version or an open issue', () => {
	assert.equal(new Set(entries.map((e) => e.slug)).size, entries.length)
	for (const e of entries) {
		assert.match(e.slug, /^[a-z0-9-]+$/)
		assert.match(e.text, /[.?]$/, e.slug)
		assert.ok(
			e.since ? !e.state : e.issue && e.state,
			`${e.slug}: since, or issue and state`
		)
	}
})

test('seeds stay on the drawing and far enough apart to tap', () => {
	const versions = [...new Set(entries.flatMap((e) => e.since ?? []))]
	for (const published of [versions, versions.slice(0, -1)]) {
		const seeds = placeSeeds(resolveFeatures(published))
		assert.equal(seeds.length, entries.length)
		for (const [i, a] of seeds.entries()) {
			assert.ok(
				a.x > 20 && a.x < view.width - 20 && a.y > 20 && a.y < view.height - 20,
				a.feature.slug
			)
			// 24 units is about 14 px on a 360 px phone; taps go to the nearest seed.
			for (const b of seeds.slice(i + 1))
				assert.ok(
					Math.hypot(a.x - b.x, a.y - b.y) > 24,
					`${a.feature.slug} and ${b.feature.slug}`
				)
		}
	}
})
