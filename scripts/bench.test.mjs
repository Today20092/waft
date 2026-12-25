import { describe, expect, it } from 'vitest'
import {
	accept,
	compare,
	failures,
	median,
	nearBudget,
	summary,
	table,
	verdict,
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
	it('fails a count over its budget, never a size', () => {
		const fail = (metric, value, unit) =>
			failures(compare(budgets, { [metric]: { value, unit } })).length
		expect(fail('counts.send.connections', 5, 'count')).toBe(1)
		expect(fail('counts.send.connections', 4, 'count')).toBe(0)
		expect(fail('web.js', 5000, 'bytes')).toBe(0)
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
	it('are a trend, never a failure, and --accept gives them no budget', () => {
		const measured = { 'net.pair.ms': { value: 20, unit: 'ms', trend: true } }
		expect(compare({}, measured)[0].status).toBe('trend')
		expect(accept({}, measured, 'why')).toEqual({})
	})

	it('say when they pass a ceiling set by hand, and still never fail', () => {
		const ceiling = { 'net.held.deliver.ms': { unit: 'ms', budget: 100 } }
		const at = (value) =>
			compare(ceiling, {
				'net.held.deliver.ms': { value, unit: 'ms', trend: true },
			})
		expect(at(100)[0].status).toBe('ok')
		expect(at(101)[0].status).toBe('over')
		expect(failures(at(101))).toEqual([])
		const measured = {
			'net.held.deliver.ms': { value: 5, unit: 'ms', trend: true },
		}
		expect(accept(ceiling, measured, 'why')).toEqual(ceiling)
	})

	it('take the median, so one slow run does not move them', () => {
		expect(median([30, 10, 900])).toBe(30)
		expect(median([10, 20, 30, 40])).toBe(25)
	})
})

describe('verdict', () => {
	const base = [100, 104, 98, 101, 110, 97, 102, 99, 103]
	const times = (f) => base.map((v) => v * f)

	it('calls a change only when nearly all runs agree on it', () => {
		expect(verdict(base, times(1.25), 'ms')).toBe('slower')
		expect(verdict(base, times(0.75), 'ms')).toBe('faster')
		expect(verdict(base, times(1.06), 'ms')).toBe('none')
	})

	it('is not moved by one slow run; one very fast run hides a change', () => {
		expect(verdict(base, [...base.slice(1), 5000], 'ms')).toBe('none')
		expect(verdict(base, [...times(1.4).slice(1), 90], 'ms')).toBe('none')
		expect(verdict(base, [...times(1.4).slice(1), 104], 'ms')).toBe('slower')
	})

	it('reads lower speed as slower, and names memory more or less', () => {
		expect(verdict(base, times(0.75), 'MiB/s')).toBe('slower')
		expect(verdict(base, times(1.25), 'bytes')).toBe('more')
	})

	it('passes over a millisecond, and too few runs', () => {
		expect(verdict(Array(9).fill(5), Array(9).fill(6), 'ms')).toBe('none')
		expect(verdict([1, 2, 3], [100, 200, 300], 'ms')).toBeNull()
	})
})

describe('the PR comment', () => {
	const row = (verdict) => ({
		metric: 'net.discovery.ms',
		unit: 'ms',
		value: 33,
		samples: [20, 33, 60],
		base: 22,
		base_samples: [19, 22, 70],
		vs_base_pct: 49,
		budget: null,
		verdict,
	})

	it('shows no percentage that the runs do not back', () => {
		const text =
			summary([row('none')], true, false) + table([row('none')], 'main')
		expect(text).toContain('no clear change')
		expect(text).toContain('22 ms (19 ms to 70 ms)')
		expect(text).not.toContain('%')
	})

	it('names a clear change first', () => {
		expect(summary([row('slower')], true, false)).toContain(
			'`net.discovery.ms` +49% slower'
		)
	})

	it('says when the core did not change', () => {
		expect(summary([], true, true)).toContain('not run')
		expect(summary([], false, false)).toBe('')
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
