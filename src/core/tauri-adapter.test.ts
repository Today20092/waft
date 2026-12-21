import { expect, test, vi } from 'vitest'

const ipc = vi.hoisted(() => ({
	handlers: new Set<(e: { payload: unknown }) => void>(),
	listens: 0,
	take: vi.fn(),
}))

vi.mock('./bindings', () => ({
	commands: { takeExternalLink: ipc.take },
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

test('the new window acknowledges taps missed while its WebView was gone', async () => {
	vi.stubGlobal('reportError', vi.fn())
	const client = createTauriClient()
	const seen: string[] = []
	const urls = [
		'waft://history#two',
		'waft://people',
		'waft://prompt#offer:undo',
	]
	let pending: { url: string; serial: number } | null = null
	for (const [index, url] of urls.entries()) {
		const acknowledged = new Promise<void>((resolve) => {
			ipc.take.mockImplementation(async (handled: number | null) => {
				if (handled === pending?.serial) {
					pending = null
					resolve()
				}
				return pending
			})
		})
		pending = { url, serial: index + 1 }
		const old = client.onExternalLink(() => seen.push('stale'))
		old()
		emit(pending)
		expect(pending).not.toBeNull()
		let show: () => void
		let rendered: (() => void) | undefined
		const arrived = new Promise<void>((resolve) => {
			show = resolve
		})
		const current = client.onExternalLink((url, done) => {
			seen.push(url)
			rendered = done
			show()
		})
		await arrived
		expect(pending).not.toBeNull()
		rendered?.()
		await acknowledged
		expect(pending).toBeNull()
		emit({ url, serial: index + 1 })
		current()
	}
	expect(seen).toEqual(urls)
	vi.unstubAllGlobals()
})
