import { afterEach, expect, test, vi } from 'vitest'
import { createBrowserHost, createLeaveGuard } from './browser-host'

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
		from: { kind: 'contact', name: 'Sam' },
		content: { kind: 'file', count: 1, size: 1, names: ['a'] },
		insteadOf: null,
		dropFolder: null,
	})
	expect(shown).toHaveLength(1)
	host.notify({ key: 'offerClosed', id: 'other' })
	expect(shown[0].close).not.toHaveBeenCalled()
	host.notify({ key: 'offerClosed', id: 't1' })
	expect(shown[0].close).toHaveBeenCalledOnce()
})

test('private browsing that blocks IndexedDB still starts, with keys in memory', async () => {
	vi.stubGlobal('indexedDB', {
		open: () => {
			throw new DOMException('blocked', 'InvalidStateError')
		},
	})
	vi.spyOn(console, 'warn').mockImplementation(() => {})
	const host = await createBrowserHost()
	expect(host.secrets).toEqual({})
	expect(() => host.storeSecret('device', new Uint8Array([1]))).not.toThrow()
})

test('closing the tab asks first only while a transfer runs', () => {
	const target = { addEventListener: vi.fn(), removeEventListener: vi.fn() }
	const guard = createLeaveGuard(target)
	guard(true)
	guard(true)
	expect(target.addEventListener).toHaveBeenCalledOnce()
	const [type, warn] = target.addEventListener.mock.calls[0]
	expect(type).toBe('beforeunload')
	const event = { preventDefault: vi.fn(), returnValue: undefined as unknown }
	warn(event)
	expect(event.preventDefault).toHaveBeenCalled()
	guard(false)
	expect(target.removeEventListener).toHaveBeenCalledWith('beforeunload', warn)
})
