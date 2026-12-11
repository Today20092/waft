import { describe, expect, it } from 'vitest'
import {
	accept,
	compare,
	failures,
	median,
	nearBudget,
	raised,
} from './bench.mjs'
import { regressions } from './bench-nightly.mjs'

const budgets = {
	'web.js': { unit: 'bytes', baseline: 1000, budget: 1050 },
	'counts.send.connections': { unit: 'count', baseline: 4, budget: 4 },
}
const status = (metric, value, unit = 'bytes') =>
	compare(budgets, { [metric]: { value, unit } })[0].status

describe('compare', () => {
	it('fails only past the budget, not past the baseline', () => {
		expect(status('web.js', 1050)).toBe('ok')
		expect(status('web.js', 1051)).toBe('over')
		expect(status('web.js', 900)).toBe('improved')
	})

	it('fails one more connection', () => {
		expect(status('counts.send.connections', 5, 'count')).toBe('over')
	})

	it('reports a metric without a budget as new', () => {
		expect(status('wasm.br', 10)).toBe('new')
	})

	it('gives the change on the baseline', () => {
		const [r] = compare(budgets, { 'web.js': { value: 1025, unit: 'bytes' } })
		expect(r.delta_pct).toBe(2.5)
	})
})

describe('accept', () => {
	it('gives sizes headroom and counts none', () => {
		const next = accept(
			budgets,
			{
				'web.js': { value: 2000, unit: 'bytes' },
				'counts.send.connections': { value: 2, unit: 'count' },
			},
			'why'
		)
		expect(next['web.js']).toEqual({
			unit: 'bytes',
			baseline: 2000,
			budget: 2200,
			note: 'why',
		})
		expect(next['counts.send.connections'].budget).toBe(2)
	})
})

describe('failures', () => {
	const mb = 1024 * 1024
	const big = { apk: { unit: 'bytes', baseline: 95 * mb, budget: 100 * mb } }
	const why = (value, was, accepted = false) =>
		failures(
			compare(big, { apk: { value: value * mb, unit: 'bytes' } }),
			was === undefined ? {} : { apk: was * mb },
			accepted
		).map((r) => r.why)

	it('passes a PR that adds next to nothing, even with main at or over the ceiling', () => {
		expect(why(99.9, 99.8)).toEqual([])
		expect(why(100.5, 100.5)).toEqual([])
		expect(why(101, 100.5)).toEqual([])
	})

	it('fails more than 1% growth, also far below the ceiling, until the label is there', () => {
		expect(why(82, 80)).toEqual(['grew'])
		expect(why(82, 80, true)).toEqual([])
	})

	it('fails growth past the ceiling even with the label: the budget must go up too', () => {
		expect(why(102, 99, true)).toEqual(['over'])
	})

	it('holds a metric main has no number for to the ceiling', () => {
		expect(why(100)).toEqual([])
		expect(why(101)).toEqual(['over'])
	})

	it('lets small files grow 2 KB, and counts not at all', () => {
		const small = (value, unit) =>
			failures(
				compare(
					{ m: { unit, baseline: 1, budget: 99_999 } },
					{ m: { value, unit } }
				),
				{ m: 17_000 },
				false
			).length
		expect([small(19_000, 'bytes'), small(19_100, 'bytes')]).toEqual([0, 1])
		expect(small(17_001, 'count')).toBe(1)
	})
})

describe('nearBudget', () => {
	it('names sizes from 95% of their budget, not counts and not a fresh baseline', () => {
		const near = (value) =>
			nearBudget(compare(budgets, { 'web.js': { value, unit: 'bytes' } }))
				.length
		expect([near(997), near(998), near(1100)]).toEqual([0, 1, 1])
		const count = { value: 4, unit: 'count' }
		expect(
			nearBudget(compare(budgets, { 'counts.send.connections': count }))
		).toEqual([])
		const fresh = { 'web.js': { value: 5000, unit: 'bytes' } }
		expect(nearBudget(compare(accept({}, fresh, 'why'), fresh))).toEqual([])
	})
})

describe('timings', () => {
	it('are a trend, never a failure, and never get a budget', () => {
		const measured = { 'net.pair.ms': { value: 20, unit: 'ms', trend: true } }
		expect(compare({}, measured)[0].status).toBe('trend')
		expect(accept({}, measured, 'why')).toEqual({})
	})

	it('take the median, so one slow run does not move them', () => {
		expect(median([30, 10, 900])).toBe(30)
		expect(median([10, 20, 30, 40])).toBe(25)
	})
})

describe('raised', () => {
	it('names a budget or baseline that went up, not a new or lower one', () => {
		const before = {
			a: { baseline: 10, budget: 10 },
			b: { baseline: 10, budget: 11 },
		}
		const after = {
			a: { baseline: 11, budget: 11 },
			b: { baseline: 9, budget: 10 },
			c: { baseline: 5, budget: 5 },
		}
		expect(raised(before, after)).toEqual(['a'])
	})
})

describe('nightly regressions', () => {
	const nights = (values, metric = 'net.pair.ms') =>
		values.map((v, i) => ({ commit: `c${i}`, timings: { [metric]: v } }))

	it('opens one when the last 3 nights are 25% worse than the 7 before', () => {
		const [r] = regressions(nights([20, 20, 21, 19, 20, 20, 20, 26, 25, 27]))
		expect(r).toMatchObject({
			metric: 'net.pair.ms',
			before: 20,
			now: 26,
			worse_pct: 30,
			good: 'c6',
			bad: 'c9',
		})
	})

	it('ignores one bad night and a small drift', () => {
		expect(
			regressions(nights([20, 20, 20, 20, 20, 20, 20, 20, 20, 60]))
		).toEqual([])
		expect(
			regressions(nights([20, 20, 20, 20, 20, 20, 20, 23, 23, 23]))
		).toEqual([])
	})

	it('reads lower speed as worse', () => {
		const speed = nights(
			[80, 80, 80, 80, 80, 80, 80, 50, 50, 50],
			'net.big_send.mib_per_s'
		)
		expect(regressions(speed)[0].worse_pct).toBe(38)
	})
})
