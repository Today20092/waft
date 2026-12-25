import { expect, test, vi } from 'vitest'
import { dialRelaysWithoutDot } from './relay-hosts'

function page() {
	const opened: unknown[][] = []
	class Socket {
		static readonly OPEN = 1
		constructor(...args: unknown[]) {
			opened.push(args)
		}
	}
	const fetch = vi.fn(async (_input: RequestInfo | URL, _init?: RequestInit) =>
		Response.json(null)
	)
	const scope = { WebSocket: Socket, fetch } as unknown as typeof globalThis
	dialRelaysWithoutDot(scope)
	return { scope, opened, fetch }
}

test('a relay socket opens without the dot, and keeps its protocols', () => {
	const { scope, opened } = page()
	const socket = new scope.WebSocket(
		'wss://use1-1.relay.n0.iroh.link./relay?token=a.',
		['iroh-relay-v2']
	)
	expect(opened).toEqual([
		['wss://use1-1.relay.n0.iroh.link/relay?token=a.', ['iroh-relay-v2']],
	])
	// The wasm glue checks both.
	expect(socket).toBeInstanceOf(scope.WebSocket)
	expect(scope.WebSocket.OPEN).toBe(1)
})

test('a relay ping goes out without the dot, and keeps its request', async () => {
	const { scope, fetch } = page()
	const { signal } = new AbortController()
	await scope.fetch(
		new Request('https://euc1-1.relay.n0.iroh.link.:8443/ping', {
			headers: { 'x-test': '1' },
			signal,
		})
	)
	const sent = fetch.mock.calls[0][0] as Request
	expect(sent.url).toBe('https://euc1-1.relay.n0.iroh.link:8443/ping')
	expect(sent.headers.get('x-test')).toBe('1')

	await scope.fetch('https://euc1-1.relay.n0.iroh.link./ping')
	expect(fetch.mock.calls[1][0]).toBe('https://euc1-1.relay.n0.iroh.link/ping')
})

test('every other address passes through untouched', async () => {
	const { scope, opened, fetch } = page()
	const request = new Request('https://dns.iroh.link/pkarr/x.')
	const init = { method: 'POST' }
	await scope.fetch(request)
	await scope.fetch('/wasm/waft_web_bg.wasm', init)
	expect(fetch.mock.calls).toEqual([
		[request, undefined],
		['/wasm/waft_web_bg.wasm', init],
	])
	expect(fetch.mock.calls[0][0]).toBe(request)
	new scope.WebSocket('ws://127.0.0.1:3340/relay')
	new scope.WebSocket('not a url:')
	expect(opened).toEqual([['ws://127.0.0.1:3340/relay'], ['not a url:']])
})
