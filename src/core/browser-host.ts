// What the browser build of the core needs from the page (see `BrowserPlatform`
// in crates/waft-web): decrypted secrets, a way to store them, notifications and
// a wake lock while transfers run, and the browser's files to send and save.

import { warnSavingToDownloads } from '@/components/sections/prepareSaveFolder'
import { notificationText } from '@/i18n/notification'
import { type BrowserFolder, browserFile } from '@/lib/browser-files'
import { type BrowserSink, createBrowserSink } from '@/lib/browser-save'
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

/** Which open notice `note` shows or closes: one per offer (and its receive) and per pair request. */
function noticeTag(note: CoreNotification): string | null {
	switch (note.key) {
		case 'incomingOffer':
		case 'offerDeclined':
		case 'offerClosed':
		case 'receiveConflict':
			return `offer:${note.id}`
		case 'pairRequest':
		case 'pairClosed':
			return `pair:${note.id}`
		default:
			return null
	}
}

/** The host for the running page. */
export async function createBrowserHost(): Promise<BrowserHost> {
	const secrets = await openSecretStore()
	const shown = new Map<string, Notification>()
	return {
		secrets: await secrets.load(),
		storeSecret(name, secret) {
			secrets.store(name, secret).catch((error) => {
				console.error(`Couldn't save the ${name} secret`, error)
			})
		},
		notify(note) {
			// An offer, conflict or pair request that ended takes its notice away.
			const tag = noticeTag(note)
			if (note.key === 'offerClosed' || note.key === 'pairClosed') {
				if (tag) shown.get(tag)?.close()
				return
			}
			// The page on screen already shows it; a system notice would repeat it.
			if (document.visibilityState === 'visible' && document.hasFocus()) return
			if ('Notification' in window && Notification.permission === 'granted') {
				const text = notificationText(note)
				if (!text) return
				const { title, body } = text
				const notice = new Notification(title, { body, icon: '/icon-192.png' })
				// A click brings the tab forward, where the offer's sheet waits.
				notice.onclick = () => window.focus()
				if (tag) {
					shown.set(tag, notice)
					notice.onclose = () => {
						if (shown.get(tag) === notice) shown.delete(tag)
					}
				}
			}
		},
		keepAlive: 'wakeLock' in navigator ? createWakeLock() : () => {},
		openFile: browserFile,
		createSink: (files) => createBrowserSink(warnSavingToDownloads, files),
	}
}
