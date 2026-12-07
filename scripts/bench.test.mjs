import { describe, expect, it } from 'vitest'
import { accept, compare, median } from './bench.mjs'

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
			budget: 2100,
			note: 'why',
		})
		expect(next['counts.send.connections'].budget).toBe(2)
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
