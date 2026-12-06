import { describe, expect, it } from 'vitest'
import { feelCurve } from './physics'
import {
	DEFAULT_RECIPE,
	PRESETS,
	parseRecipe,
	serialize,
	shuffled,
} from './recipe'

describe('Waftling recipe', () => {
	it('round-trips through the saved form', () => {
		for (const p of PRESETS) expect(parseRecipe(serialize(p))).toEqual(p)
	})

	it('rejects what is not a recipe and repairs unknown parts', () => {
		expect(parseRecipe('')).toBeNull()
		expect(parseRecipe('not json')).toBeNull()
		expect(parseRecipe('{"body":"puff"}')).toBeNull()
		const fixed = parseRecipe(
			'{"v":1,"body":"dragon","feel":"bouncy","cheeks":"yes"}'
		)
		expect(fixed).toEqual({ ...DEFAULT_RECIPE, feel: 'bouncy' })
	})

	it('shuffles the look but keeps how it moves', () => {
		const base = {
			...DEFAULT_RECIPE,
			style: '3d',
			feel: 'calm',
			energy: 'still',
			reactions: false,
		} as const
		const r = shuffled(base, () => 0.99)
		expect(r).toMatchObject({
			style: '3d',
			feel: 'calm',
			energy: 'still',
			reactions: false,
			extra: 'glasses',
		})
	})

	it('gives each feel its easing: calm and smooth settle, bouncy overshoots', () => {
		const peak = (f: 'calm' | 'smooth' | 'bouncy') =>
			Math.max(...feelCurve(f).map(([, y]) => y))
		const end = (f: 'calm' | 'smooth' | 'bouncy') =>
			feelCurve(f).at(-1)?.[1] ?? 0
		expect(peak('bouncy')).toBeGreaterThan(1.2)
		expect(peak('smooth')).toBeLessThan(1.02)
		expect(peak('calm')).toBeLessThan(1.02)
		for (const f of ['calm', 'smooth', 'bouncy'] as const)
			expect(end(f)).toBeCloseTo(1, 1)
	})
})
