// What the browser build of the core needs from the page (see `BrowserPlatform`
// in crates/waft-web): decrypted secrets, a way to store them, notifications and
// a wake lock while transfers run, and the browser's files to send and save.

import { notificationText } from '@/i18n/notification'
import { type BrowserFolder, browserFile } from '@/lib/browser-files'
import {
	type BrowserSink,
	clearStaleTempFiles,
	createBrowserSink,
} from '@/lib/browser-save'
import { request } from '@/lib/idb'
import type { Notification as CoreNotification } from './bindings'

/** The object `WaftCore.start` receives. */
export type BrowserHost = {
	secrets: Record<string, Uint8Array>
	storeSecret(name: string, secret: Uint8Array): void
	notify(notification: CoreNotification): void
	keepAlive(active: boolean): void
	/** A picked or dropped `File` or folder, by the handle in `ItemSource::Browser`. */
	openFile(handle: number): File | BrowserFolder | undefined
	/** Where a receive of `files` files writes. */
	createSink(files: number): Promise<BrowserSink>
}

const DB_NAME = 'waft'
const STORE = 'secrets'
// The AES key's own row. Secret names come from the core and never start with '#'.
const KEY_ID = '#key'

type Sealed = { iv: Uint8Array<ArrayBuffer>; data: ArrayBuffer }

function openDb(): Promise<IDBDatabase> {
	const open = indexedDB.open(DB_NAME, 1)
	open.onupgradeneeded = () => open.result.createObjectStore(STORE)
	return request(open)
}

/**
 * The secret store: rows in IndexedDB, sealed with AES-GCM under a key that
 * WebCrypto keeps non-extractable, so neither the key nor plaintext secrets sit
 * in storage that a dump of the profile, or a script reading storage, could copy.
 */
async function openSecretStore(db?: IDBDatabase) {
	const database = db ?? (await openDb())
	const tx = (mode: IDBTransactionMode) =>
		database.transaction(STORE, mode).objectStore(STORE)

	let key = (await request(tx('readonly').get(KEY_ID))) as CryptoKey | undefined
	if (!key) {
		key = await crypto.subtle.generateKey(
			{ name: 'AES-GCM', length: 256 },
			false,
			['encrypt', 'decrypt']
		)
		await request(tx('readwrite').put(key, KEY_ID))
	}
	const aes = key

	return {
		async load(): Promise<Record<string, Uint8Array>> {
			const store = tx('readonly')
			const [names, rows] = await Promise.all([
				request(store.getAllKeys()),
				request(store.getAll()),
			])
			const secrets: Record<string, Uint8Array> = {}
			for (const [i, name] of names.entries()) {
				if (name === KEY_ID) continue
				const { iv, data } = rows[i] as Sealed
				secrets[String(name)] = new Uint8Array(
					await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, aes, data)
				)
			}
			return secrets
		},
		async store(name: string, secret: Uint8Array): Promise<void> {
			const iv = crypto.getRandomValues(new Uint8Array(12))
			const data = await crypto.subtle.encrypt(
				{ name: 'AES-GCM', iv },
				aes,
				new Uint8Array(secret)
			)
			await request(tx('readwrite').put({ iv, data } satisfies Sealed, name))
		},
	}
}

/**
 * Holds a screen wake lock while `keepAlive(true)` is in effect, so a phone
 * doesn't sleep mid-transfer. The browser drops the lock when the tab is hidden;
 * it's taken again when the tab comes back.
 */
function createWakeLock() {
	let wanted = false
	let lock: WakeLockSentinel | null = null

	async function acquire() {
		if (!wanted || lock || document.visibilityState !== 'visible') return
		try {
			const taken = await navigator.wakeLock.request('screen')
			// keepAlive(false), or a second request, may have won while this one was pending.
			if (!wanted || lock) return void taken.release()
			lock = taken
			lock.addEventListener('release', () => {
				lock = null
			})
		} catch {
			// Unsupported, or refused (battery saver). Transfers still run.
		}
	}

	document.addEventListener('visibilitychange', acquire)

	return (active: boolean) => {
		wanted = active
		if (active) void acquire()
		else void lock?.release()
	}
}

/** Which open notice `note` shows, replaces or closes: one per transfer (or
 * batch of finished ones) and per pair request. */
function noticeTag(note: Exclude<CoreNotification, { key: 'clear' }>): string {
	switch (note.key) {
		case 'myDeviceRequest':
		case 'myDeviceClosed':
			return `device:${note.id}`
		case 'pairRequest':
		case 'pairClosed':
			return `pair:${note.id}`
		case 'received':
		case 'sent':
			return `transfer:${note.alert}`
		default:
			return `transfer:${note.id}`
	}
}

/** The finished transfer whose History row a click on `note` opens. A
 * question needs none: its sheet waits on every screen. */
function finishedTransfer(note: CoreNotification): string | null {
	switch (note.key) {
		case 'received':
		case 'sent':
		case 'sendEnded':
		case 'transferFailed':
			return note.id
		default:
			return null
	}
}

/**
 * Secrets that last only while the page is open, like `MemoryStorage` in
 * crates/waft-web: a private window that blocks IndexedDB still receives links,
 * as a new device each time.
 */
function memorySecretStore() {
	const kept: Record<string, Uint8Array> = {}
	return {
		load: async () => ({ ...kept }),
		store: async (name: string, secret: Uint8Array) => {
			kept[name] = new Uint8Array(secret)
		},
	}
}

/** The core's name for it (`DEVICE_KEY` in crates/waft-core/src/net.rs). */
const DEVICE_KEY = 'device-key'
let deviceKeyNotSaved = false
const deviceKeyListeners = new Set<() => void>()

function tellDeviceKeyNotSaved() {
	deviceKeyNotSaved = true
	for (const listener of deviceKeyListeners) listener()
}

/**
 * Hears that this browser didn't save the device key, so the page is a new device once
 * it closes (#726). Heard at once when it already happened: that can be before
 * the first screen shows.
 */
export function onDeviceKeyNotSaved(listener: () => void): () => void {
	deviceKeyListeners.add(listener)
	if (deviceKeyNotSaved) listener()
	return () => void deviceKeyListeners.delete(listener)
}

async function secretStore() {
	try {
		const store = await openSecretStore()
		return { store, secrets: await store.load() }
	} catch (error) {
		console.warn(
			"Couldn't open IndexedDB; keys last until the tab closes",
			error
		)
		tellDeviceKeyNotSaved()
		return { store: memorySecretStore(), secrets: {} }
	}
}

/**
 * Asks before the tab closes or reloads while `active`: that would stop every
 * transfer and drop what was received but not yet saved.
 */
export function createLeaveGuard(
	target: Pick<Window, 'addEventListener' | 'removeEventListener'> = window
) {
	const warn = (event: BeforeUnloadEvent) => {
		event.preventDefault()
		// Older Chromium and Safari still need returnValue set.
		event.returnValue = ''
	}
	let on = false
	return (active: boolean) => {
		if (active === on) return
		on = active
		if (active) target.addEventListener('beforeunload', warn)
		else target.removeEventListener('beforeunload', warn)
	}
}

/** The host for the running page. `onFolderUnavailable` hears when a receive
 * saves to Downloads because the remembered folder can't be used; `openLink`
 * opens a `waft://` link in the page. */
export async function createBrowserHost(
	onFolderUnavailable?: (name: string) => void,
	openLink?: (url: string) => void
): Promise<BrowserHost> {
	const { store: secrets, secrets: loaded } = await secretStore()
	const shown = new Map<string, Notification>()
	const wakeLock = 'wakeLock' in navigator ? createWakeLock() : () => {}
	const leaveGuard = createLeaveGuard()
	void clearStaleTempFiles()
	return {
		secrets: loaded,
		storeSecret(name, secret) {
			secrets.store(name, secret).catch((error) => {
				console.error(`Couldn't save the ${name} secret`, error)
				if (name === DEVICE_KEY) tellDeviceKeyNotSaved()
			})
		},
		notify(note) {
			if (note.key === 'clear') {
				for (const notice of shown.values()) notice.close()
				shown.clear()
				return
			}
			const tag = noticeTag(note)
			if (
				note.key === 'offerClosed' ||
				note.key === 'pairClosed' ||
				note.key === 'myDeviceClosed' ||
				note.key === 'offerDeclined'
			) {
				shown.get(tag)?.close()
				return
			}
			// Refused, or no such API: the page says it all the same.
			if (!('Notification' in window) || Notification.permission !== 'granted')
				return
			const text = notificationText(note)
			if (!text) return
			const { title, body } = text
			let notice: Notification
			try {
				// The same tag replaces a notice in place.
				notice = new Notification(title, { body, icon: '/icon-192.png', tag })
			} catch {
				// Chrome on Android has the API but lets only a service worker use it.
				return
			}
			const finished = finishedTransfer(note)
			notice.onclick = () => {
				window.focus()
				if (note.key === 'myDeviceRequest') openLink?.('waft://people')
				if (finished) openLink?.(`waft://history#${finished}`)
			}
			shown.set(tag, notice)
			notice.onclose = () => {
				if (shown.get(tag) === notice) shown.delete(tag)
			}
		},
		// The core says when any transfer runs: the screen stays on and closing asks first.
		keepAlive(active) {
			wakeLock(active)
			leaveGuard(active)
		},
		openFile: browserFile,
		createSink: (files) => createBrowserSink(onFolderUnavailable, files),
	}
}
