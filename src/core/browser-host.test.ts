import { afterEach, expect, test, vi } from 'vitest'
import { createBrowserHost } from './browser-host'

// Every IndexedDB request resolves with its `result` at once.
vi.mock('@/lib/idb', () => ({
	request: (req: { result: unknown }) => Promise.resolve(req.result),
}))

afterEach(() => {
	vi.unstubAllGlobals()
	vi.restoreAllMocks()
})

test('an offer that closed takes its notice away', async () => {
	// A secret store that already has its key and no secrets.
	const store = {
		get: () => ({ result: 'key' }),
		getAllKeys: () => ({ result: [] }),
		getAll: () => ({ result: [] }),
	}
	const db = { transaction: () => ({ objectStore: () => store }) }
	vi.stubGlobal('indexedDB', { open: () => ({ result: db }) })
	const shown: { close: () => void }[] = []
	vi.stubGlobal(
		'Notification',
		class {
			static permission = 'granted'
			close = vi.fn()
			constructor() {
				shown.push(this)
			}
		}
	)
	vi.spyOn(document, 'hasFocus').mockReturnValue(false)

	const host = await createBrowserHost()
	host.notify({
		key: 'incomingOffer',
		id: 't1',
		name: 'Sam',
		count: 1,
		insteadOf: null,
		dropFolder: null,
	})
	expect(shown).toHaveLength(1)
	host.notify({ key: 'offerClosed', id: 'other' })
	expect(shown[0].close).not.toHaveBeenCalled()
	host.notify({ key: 'offerClosed', id: 't1' })
	expect(shown[0].close).toHaveBeenCalledOnce()
})
