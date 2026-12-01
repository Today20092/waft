import { describe, expect, it } from 'vitest'
import { applyTransferEvent, type Route } from '@/core'
import { routeStatus } from './format'

function running(route: Route) {
	let state = applyTransferEvent(
		{},
		{
			id: 't',
			change: {
				kind: 'started',
				direction: 'send',
				items: [{ name: 'a', size: 100 * 1024 * 1024 }],
				recipients: [{ kind: 'link' }],
			},
		},
		0
	)
	state = applyTransferEvent(
		state,
		{ id: 't', change: { kind: 'route', route } },
		0
	)
	// 38 MB in the first second.
	state = applyTransferEvent(
		state,
		{
			id: 't',
			change: { kind: 'progress', done: 38 * 1024 * 1024, total: 1 },
		},
		1000
	)
	return state.t as NonNullable<typeof state.t>
}

describe('routeStatus', () => {
	it('names the route with the speed', () => {
		expect(routeStatus(running('local'), 1000)).toBe(
			'On local network · 38 MB/s'
		)
		expect(routeStatus(running('direct'), 1000)).toBe('Direct · 38 MB/s')
	})

	it('waits 5 s before calling a route relayed, since it may go direct', () => {
		expect(routeStatus(running('relay'), 1000)).toBeUndefined()
		expect(routeStatus(running('relay'), 5000)).toBe('Via relay · 38 MB/s')
	})
})
