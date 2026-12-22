import { expect, test, vi } from 'vitest'

const ipc = vi.hoisted(() => ({
	handlers: new Set<(e: { payload: unknown }) => void>(),
	listens: 0,
	take: vi.fn(),
	takeItems: vi.fn(async (): Promise<unknown[]> => []),
}))

vi.mock('./bindings', () => ({
	commands: { takeExternalLink: ipc.take, takeExternalItems: ipc.takeItems },
	events: Object.fromEntries(
		['coreUpdate', 'externalItemsWaiting', 'externalLink', 'updateChanged'].map(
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

test('a share offered while no window listened reaches the next one, once', async () => {
	vi.stubGlobal('reportError', vi.fn())
	const client = createTauriClient()
	const share = (name: string) => ({
		items: [{ name }],
		to: null,
		unreadable: 0,
	})
	let waiting = [share('while closed')]
	ipc.takeItems.mockImplementation(async () => waiting.splice(0))
	const seen: string[] = []
	const stop = client.onExternalItems(({ items }) => {
		seen.push(items[0].name)
	})
	await vi.waitFor(() => expect(seen).toEqual(['while closed']))
	waiting = [share('now')]
	emit(null)
	await vi.waitFor(() => expect(seen).toEqual(['while closed', 'now']))
	stop()
	await Promise.resolve()
	waiting = [share('later')]
	emit(null)
	await Promise.resolve()
	expect(waiting).toHaveLength(1)
	vi.unstubAllGlobals()
})
