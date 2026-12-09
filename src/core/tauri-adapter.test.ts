import { expect, test, vi } from 'vitest'

const ipc = vi.hoisted(() => ({
	handlers: new Set<(e: { payload: unknown }) => void>(),
	listens: 0,
}))

vi.mock('./bindings', () => ({
	commands: {},
	events: Object.fromEntries(
		['coreUpdate', 'externalItems', 'externalLink', 'updateChanged'].map(
			(name) => [
				name,
				{
					listen: async (handler: (e: { payload: unknown }) => void) => {
						ipc.listens++
						ipc.handlers.add(handler)
						return () => ipc.handlers.delete(handler)
					},
				},
			]
		)
	),
}))

const { createTauriClient } = await import('./tauri-adapter')

const emit = (payload: unknown) => {
	for (const handler of ipc.handlers) handler({ payload })
}

test('every onEvent shares one core-update listener, closed with the last', async () => {
	const client = createTauriClient()
	const seen: string[] = []
	const stopA = client.onEvent(() => seen.push('a'))
	const stopB = client.onEvent(() => {
		throw new Error('one bad listener')
	})
	const stopC = client.onEvent(() => seen.push('c'))
	await Promise.resolve()
	expect(ipc.listens).toBe(1)

	vi.stubGlobal('reportError', () => {})
	emit({ kind: 'contacts' })
	vi.unstubAllGlobals()
	expect(seen).toEqual(['a', 'c'])

	stopA()
	stopB()
	stopB()
	expect(ipc.handlers.size).toBe(1)
	stopC()
	await Promise.resolve()
	expect(ipc.handlers.size).toBe(0)

	// A later hook opens a fresh one.
	const stopD = client.onEvent(() => {})
	expect(ipc.listens).toBe(2)
	stopD()
})
