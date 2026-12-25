import { afterEach, expect, test, vi } from 'vitest'
import type { Notification as CoreNotification } from './bindings'
import {
	createBrowserHost,
	createLeaveGuard,
	type Notice,
} from './browser-host'

// Every IndexedDB request resolves with its `result` at once.
vi.mock('@/lib/idb', () => ({
	request: async (req: { result?: unknown; error?: unknown }) => {
		if (req.error) throw req.error
		return req.result
	},
}))

afterEach(() => {
	vi.unstubAllGlobals()
	vi.restoreAllMocks()
})

/** A host in a page whose browser shows notices with `Notice`. */
async function hostWith(Notice: unknown, openLink?: (url: string) => void) {
	// A secret store that already has its key and no secrets.
	const store = {
		get: () => ({ result: 'key' }),
		getAllKeys: () => ({ result: [] }),
		getAll: () => ({ result: [] }),
	}
	const db = { transaction: () => ({ objectStore: () => store }) }
	vi.stubGlobal('indexedDB', { open: () => ({ result: db }) })
	vi.stubGlobal('Notification', Notice)
	return createBrowserHost(undefined, openLink)
}

type Shown = {
	title: string
	tag: string
	close: () => void
	onclick?: () => void
}

function noticeRecorder() {
	const shown: Shown[] = []
	class Notice {
		static permission = 'granted'
		tag: string
		close = vi.fn()
		constructor(
			public title: string,
			options: { tag: string }
		) {
			this.tag = options.tag
			shown.push(this)
		}
	}
	return { shown, Notice }
}

// Each notification comes with what the core says to show for it
// (`notify/wording.rs`).
const said = (
	note: CoreNotification,
	tag: string,
	tap = ''
): [CoreNotification, Notice] => [note, { tag, tap, title: 'T', body: 'B' }]

const content = { kind: 'file', count: 1, size: 1, names: ['a'] } as const
const offer = (id: string) =>
	said(
		{
			key: 'incomingOffer',
			id,
			question: `q-${id}`,
			from: { kind: 'contact', name: 'Sam' },
			content: { ...content, names: ['a'] },
			insteadOf: null,
			dropFolder: null,
		},
		`transfer:${id}`,
		`prompt:offer:${id}`
	)
const received = (id: string, alert: string) =>
	said(
		{
			key: 'received',
			id,
			alert,
			saved: true,
			from: { kind: 'contact', name: 'Sam' },
			content: { ...content, names: ['a'] },
			alreadyHere: false,
		},
		`transfer:${alert}`,
		`details:${id}`
	)

test('a later permission grant lets My devices open People and retire its own alert', async () => {
	const { shown, Notice } = noticeRecorder()
	vi.spyOn(window, 'focus').mockImplementation(() => {})
	const openLink = vi.fn()
	const host = await hostWith(Notice, openLink)
	const request = said(
		{ key: 'myDeviceRequest', id: 'a', name: 'Laptop' },
		'device:a',
		'people'
	)
	Notice.permission = 'denied'
	host.notify(...request)
	expect(shown).toHaveLength(0)
	Notice.permission = 'granted'
	host.notify(...request)
	shown[0].onclick?.()
	expect(openLink).toHaveBeenCalledExactlyOnceWith('waft://people')
	host.notify(...said({ key: 'pairClosed', id: 'a' }, 'pair:a'))
	expect(shown[0].close).not.toHaveBeenCalled()
	host.notify(...said({ key: 'myDeviceClosed', id: 'a' }, 'device:a'))
	expect(shown[0].close).toHaveBeenCalledOnce()
})

test('an offer that closed takes its own notice away, and no other', async () => {
	const { shown, Notice } = noticeRecorder()
	const host = await hostWith(Notice)
	host.notify(...offer('t1'))
	host.notify(...offer('t2'))
	expect(shown).toHaveLength(2)
	host.notify(...said({ key: 'offerClosed', id: 'other' }, 'transfer:other'))
	expect(shown[0].close).not.toHaveBeenCalled()
	host.notify(...said({ key: 'offerClosed', id: 't1' }, 'transfer:t1'))
	expect(shown[0].close).toHaveBeenCalledOnce()
	expect(shown[1].close).not.toHaveBeenCalled()
})

test('a declined offer leaves no Accept notice while Undo is in the page', async () => {
	const { shown, Notice } = noticeRecorder()
	const host = await hostWith(Notice)
	host.notify(...offer('t'))
	host.notify(
		...said({ key: 'offerDeclined', id: 't', question: 'q-t' }, 'transfer:t')
	)
	expect(shown[0].close).toHaveBeenCalledOnce()
	expect(shown).toHaveLength(1)
})

test('a click brings the page forward at the finished transfer', async () => {
	const { shown, Notice } = noticeRecorder()
	const focus = vi.spyOn(window, 'focus').mockImplementation(() => {})
	const openLink = vi.fn()
	const host = await hostWith(Notice, openLink)
	host.notify(...offer('t1'))
	shown[0].onclick?.()
	expect(focus).toHaveBeenCalledOnce()
	// The offer's sheet waits on whatever screen is open.
	expect(openLink).not.toHaveBeenCalled()
	// A batch keeps one notice, and opens its newest row.
	host.notify(...received('t2', 't2'))
	host.notify(...received('t3', 't2'))
	expect(shown[2].tag).toBe(shown[1].tag)
	shown[2].onclick?.()
	expect(openLink).toHaveBeenCalledExactlyOnceWith('waft://history#t3')
})

test('refused or unusable notifications leave the app running', async () => {
	class Refused {
		static permission = 'denied'
		constructor() {
			throw new Error('not allowed')
		}
	}
	const refused = await hostWith(Refused)
	expect(() => refused.notify(...offer('t1'))).not.toThrow()
	// Chrome on Android: allowed, yet the constructor always throws.
	class Illegal {
		static permission = 'granted'
		constructor() {
			throw new TypeError('Illegal constructor')
		}
	}
	const illegal = await hostWith(Illegal)
	expect(() => illegal.notify(...offer('t1'))).not.toThrow()
	vi.stubGlobal('Notification', undefined)
	Reflect.deleteProperty(window, 'Notification')
	expect(() => illegal.notify(...offer('t1'))).not.toThrow()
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

test('Hide names closes old questions and the latest result in each batch', async () => {
	const { shown, Notice } = noticeRecorder()
	const host = await hostWith(Notice)
	host.notify(...offer('q'))
	host.notify(...received('one', 'one'))
	host.notify(...received('two', 'one'))
	host.notify(...said({ key: 'clear' }, ''))
	host.notify(...said({ key: 'clear' }, ''))
	expect(shown[0].close).toHaveBeenCalledOnce()
	expect(shown[2].close).toHaveBeenCalledOnce()
})

// #726: a private window without IndexedDB, or full storage, only logged it.
test('a device key that is not saved is heard, also by a later listener', async () => {
	vi.spyOn(console, 'warn').mockImplementation(() => {})
	vi.spyOn(console, 'error').mockImplementation(() => {})
	const failed = { error: new DOMException('refused', 'QuotaExceededError') }
	const key = await crypto.subtle.generateKey(
		{ name: 'AES-GCM', length: 256 },
		false,
		['encrypt', 'decrypt']
	)
	const store = {
		get: () => ({ result: key }),
		getAllKeys: () => ({ result: [] }),
		getAll: () => ({ result: [] }),
		put: () => failed,
	}
	const db = { transaction: () => ({ objectStore: () => store }) }

	for (const opened of [{ result: db }, failed]) {
		vi.resetModules()
		const page = await import('./browser-host')
		vi.stubGlobal('indexedDB', { open: () => opened })
		const host = await page.createBrowserHost()
		const early = vi.fn()
		page.onDeviceKeyNotSaved(early)
		if ('result' in opened) {
			host.storeSecret('localsend-key', new Uint8Array(32))
			await vi.waitFor(() => expect(console.error).toHaveBeenCalledTimes(1))
			expect(early).not.toHaveBeenCalled()
			host.storeSecret('device-key', new Uint8Array(32))
		}
		await vi.waitFor(() => expect(early).toHaveBeenCalled())
		const late = vi.fn()
		page.onDeviceKeyNotSaved(late)
		expect(late).toHaveBeenCalled()
	}
})
