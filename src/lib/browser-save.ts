// Where the browser build saves received files: a folder the user picks
// (File System Access API, remembered in IndexedDB), or else the browser's
// downloads, zipped when the receive holds more than one file.
//
// Files arrive in chunks and are never held whole in memory. A picked folder
// gets each chunk straight into a writable stream. A download of one file
// first tries the browser's save dialog (`showSaveFilePicker`, Chromium, only
// while the accepting click still counts) and streams into the file picked there.
// Otherwise it collects the chunks into a Blob, which browsers keep on disk
// (not in the JS heap), then hands the finished file or ZIP64 to the browser
// (ADR 0006).

import { t } from '@/i18n'
import { request } from './idb'

type DirectoryPicker = (options?: {
	id?: string
	mode?: 'read' | 'readwrite'
	startIn?: 'downloads'
}) => Promise<FileSystemDirectoryHandle>

/**
 * A receive's destination. Paths use `/` ("Trip/a.jpg"). Files arrive one at a
 * time: `open`, any number of `write`s, then `close`.
 */
export type BrowserSink = {
	/** Whether a file already exists there, so the core can ask keep both or replace. */
	exists(path: string): Promise<boolean>
	/** Starts a file; whatever is at `path` is replaced when it closes. */
	open(path: string): Promise<void>
	write(chunk: Uint8Array<ArrayBuffer>): Promise<void>
	/** The open file is complete. */
	close(): Promise<void>
	/** The receive failed: drop the open file, leaving nothing half-written. */
	abort(): Promise<void>
	/** All files are written: downloads start now in the fallback. */
	finish(): Promise<void>
	/**
	 * Called once after `finish`: where receive `id` is, when the browser
	 * confirmed writing it. A download it was only asked for gives undefined,
	 * and is kept under `id` for {@link saveAgain}.
	 */
	landed(id: string): string | undefined
}

type Access = { mode: 'readwrite' }
type SaveFolder = FileSystemDirectoryHandle & {
	queryPermission(access: Access): Promise<PermissionState>
	requestPermission(access: Access): Promise<PermissionState>
	keys(): AsyncIterator<string>
}

const picker = (globalThis as { showDirectoryPicker?: DirectoryPicker })
	.showDirectoryPicker

type SaveFilePicker = (options?: {
	suggestedName?: string
	startIn?: 'downloads'
}) => Promise<FileSystemFileHandle>

const savePicker = (globalThis as { showSaveFilePicker?: SaveFilePicker })
	.showSaveFilePicker

/**
 * A file the user picks in the save dialog, open for writing, or undefined
 * when the browser has no dialog or the click no longer counts: the caller
 * falls back to a Blob download. Throws when the user cancels, which aborts
 * the receive.
 */
async function pickSaveFile(name: string) {
	const activation = (navigator as { userActivation?: { isActive: boolean } })
		.userActivation
	if (!savePicker || !activation?.isActive) return undefined
	try {
		const handle = await savePicker({
			suggestedName: name,
			startIn: 'downloads',
		})
		return { name: handle.name, writable: await handle.createWritable() }
	} catch (error) {
		if (error instanceof DOMException && error.name === 'AbortError')
			throw error
		return undefined
	}
}

/** Whether this browser can save straight into a folder. */
export const CAN_PICK_FOLDER = typeof picker === 'function'

// A database of its own, so the secrets store never sees this row.
const STORE = 'folder'

async function stored<T>(
	mode: IDBTransactionMode,
	run: (store: IDBObjectStore) => IDBRequest<T>
): Promise<T> {
	const open = indexedDB.open('waft-save', 1)
	open.onupgradeneeded = () => open.result.createObjectStore(STORE)
	const db = await request(open)
	try {
		return await request(run(db.transaction(STORE, mode).objectStore(STORE)))
	} finally {
		db.close()
	}
}

let folder: Promise<SaveFolder | undefined> | undefined

function remembered() {
	folder ??= picker
		? stored<SaveFolder | undefined>('readonly', (s) => s.get(STORE)).catch(
				() => undefined
			)
		: Promise.resolve(undefined)
	return folder
}

/** The remembered folder's name; undefined when saving goes to downloads. */
export async function saveFolderName(): Promise<string | undefined> {
	return (await remembered())?.name
}

/**
 * Asks for the folder to save into and remembers it. Call from a click: the
 * picker needs a user gesture. Resolves to its name, or undefined if the user
 * cancels, which keeps the previous choice.
 */
export async function chooseSaveFolder(): Promise<string | undefined> {
	if (!picker) return
	let picked: SaveFolder
	try {
		picked = (await picker({
			id: 'waft-receive',
			mode: 'readwrite',
			startIn: 'downloads',
		})) as SaveFolder
	} catch {
		return
	}
	folder = Promise.resolve(picked)
	// Storage blocked (private window): the pick lasts until the page closes.
	await stored('readwrite', (s) => s.put(picked, STORE)).catch((error) => {
		console.warn("Couldn't remember the save folder", error)
	})
	return picked.name
}

/** Saves go to downloads again, also after a reload. */
export async function forgetSaveFolder(): Promise<void> {
	folder = Promise.resolve(undefined)
	await stored('readwrite', (s) => s.delete(STORE)).catch((error) => {
		console.warn("Couldn't forget the save folder", error)
	})
}

/** Whether files can be written to `root` now; `ask` may show the browser's prompt. */
async function usable(root: SaveFolder, ask: boolean) {
	const access: Access = { mode: 'readwrite' }
	try {
		let state = await root.queryPermission(access)
		if (state === 'prompt' && ask) state = await root.requestPermission(access)
		if (state !== 'granted') return false
		// A folder deleted or moved since it was picked throws here.
		await root.keys().next()
		return true
	} catch {
		return false
	}
}

// The permission prompt a click started; a receive waits for its answer.
let permissionPrompt: Promise<unknown> = Promise.resolve()
// Whether a click has asked yet: its caller says if the folder is unusable.
let clickAsked = false

/**
 * Call from the click that starts a receive: after a reload the browser wants the
 * user's OK for the remembered folder again, and only asks during a click.
 * Resolves to the folder's name if files will go to downloads instead.
 */
export function allowSaveFolder(): Promise<string | undefined> {
	clickAsked = true
	const answer = remembered().then(async (root) =>
		root && !(await usable(root, true)) ? root.name : undefined
	)
	permissionPrompt = answer
	return answer
}

/**
 * The folder a path's file lives in. Without `create`, a missing folder gives
 * undefined, so asking about a file never leaves empty folders behind.
 */
async function parentOf(
	root: FileSystemDirectoryHandle,
	path: string,
	create: boolean
) {
	const parts = path.split('/').filter((p) => p && p !== '.' && p !== '..')
	const name = parts.pop() ?? 'file'
	let dir = root
	for (const part of parts) {
		try {
			dir = await dir.getDirectoryHandle(part, { create })
		} catch (error) {
			if (
				!create &&
				error instanceof DOMException &&
				error.name === 'NotFoundError'
			)
				return undefined
			throw error
		}
	}
	return { dir, name }
}

function folderSink(root: FileSystemDirectoryHandle): BrowserSink {
	let open:
		| {
				writable: FileSystemWritableFileStream
				dir: FileSystemDirectoryHandle
				name: string
				existed: boolean
		  }
		| undefined
	const current = () => {
		if (!open) throw new Error('no file is open')
		return open
	}
	const there = (dir: FileSystemDirectoryHandle, name: string) =>
		dir.getFileHandle(name).then(
			() => true,
			() => false
		)
	// Names the core was told are taken: it opens one only to replace the file.
	const taken = new Set<string>()
	return {
		async exists(path) {
			const parent = await parentOf(root, path, false)
			const found = !!parent && (await there(parent.dir, parent.name))
			if (found) taken.add(path)
			return found
		},
		async open(path) {
			const { dir, name: wanted } = (await parentOf(root, path, true))!
			let name = wanted
			// Another receive took the name since the core asked: keep both.
			if (!taken.has(path))
				for (let n = 1; await there(dir, name); n++)
					name = wanted.replace(/^(.+?)(\.[^.]*)?$/, `$1 (${n})$2`)
			let existed = true
			const handle = await dir.getFileHandle(name).catch(() => {
				existed = false
				return dir.getFileHandle(name, { create: true })
			})
			// The browser writes to a temporary copy and swaps it in on close.
			const writable = await handle.createWritable().catch(async (error) => {
				// Refused: an empty file left behind would look received.
				if (!existed) await dir.removeEntry(name).catch(() => {})
				throw error
			})
			open = { writable, dir, name, existed }
		},
		write: (chunk) => current().writable.write(chunk),
		async close() {
			await current().writable.close()
			open = undefined
		},
		async abort() {
			const file = open
			open = undefined
			if (!file) return
			await file.writable.abort().catch(() => {})
			if (!file.existed) await file.dir.removeEntry(file.name).catch(() => {})
		},
		finish: async () => {},
		landed: () => root.name,
	}
}

// ---------- the finished download, kept for "Save again" ----------

type Download = {
	url: string
	name: string
	size: number
	/** Temporary files behind it. */
	temp: string[]
	/** When the browser was last asked for it, and when it is let go. */
	askedAt: number
	until: number
	expiry?: ReturnType<typeof setTimeout>
}

/** How long, how many and how much a page keeps; the newest always stays. */
const KEEP_MS = 30 * 60_000
const KEEP_MOST = 5
const KEEP_BYTES = 2 * 1024 ** 3

/** Downloads that can be saved again, by transfer, oldest first (#482, #586). */
const kept = new Map<string, Download>()
/** Let go, but the browser may still be reading them. */
const leaving = new Set<Download>()
const listeners = new Set<() => void>()
const changed = () => {
	for (const listener of listeners) listener()
}

/** Calls `listener` when a download is kept, asked for again or let go. */
export function onKeptDownloads(listener: () => void): () => void {
	listeners.add(listener)
	return () => listeners.delete(listener)
}

/** When transfer `id`'s download is let go; undefined when it can't be saved again. */
export function keptUntil(id: string): number | undefined {
	return kept.get(id)?.until
}

/**
 * Asks the browser to download it, now or once more. It may block a click that
 * comes long after the user's tap, and never says so.
 */
function ask(file: Download) {
	const a = document.createElement('a')
	a.href = file.url
	a.download = file.name
	a.click()
	file.askedAt = Date.now()
	file.until = file.askedAt + KEEP_MS
}

function keep(id: string, file: Download) {
	clearTimeout(file.expiry)
	kept.set(id, file)
	file.expiry = setTimeout(
		() => forgetDownload(id),
		Math.max(0, file.until - Date.now())
	)
	const bytes = () => [...kept.values()].reduce((sum, d) => sum + d.size, 0)
	for (const oldest of [...kept.keys()]) {
		if (oldest === id) continue
		if (kept.size <= KEEP_MOST && bytes() <= KEEP_BYTES) break
		forgetDownload(oldest)
	}
	changed()
}

/** Downloads transfer `id`'s file or zip again, without receiving it again. */
export function saveAgain(id: string) {
	const file = kept.get(id)
	if (!file) return
	ask(file)
	keep(id, file)
}

/** Deletes what is behind a download: its URL and temporary files. */
function release(file: Download) {
	leaving.delete(file)
	URL.revokeObjectURL(file.url)
	for (const name of file.temp) tempInUse.delete(name)
	void clearStaleTempFiles()
}

/**
 * Transfer `id` can't be saved again from now on. A download the browser may
 * still be copying isn't cut short (Safari and Firefox stop one whose URL
 * goes): its data goes a minute after it was asked for, longer for a big file.
 */
export function forgetDownload(id: string) {
	const file = kept.get(id)
	if (!file) return
	kept.delete(id)
	clearTimeout(file.expiry)
	leaving.add(file)
	// shortcut: no browser says when a download ends; this allows 20 MB a second.
	const copying = 60_000 + file.size / 20_000
	setTimeout(
		() => leaving.has(file) && release(file),
		Math.max(0, file.askedAt + copying - Date.now())
	)
	changed()
}

/** The page closes: nothing can be saved again from it. */
function forgetAll() {
	for (const id of [...kept.keys()]) forgetDownload(id)
	for (const file of [...leaving]) release(file)
}

if (typeof window !== 'undefined')
	window.addEventListener('pagehide', forgetAll)

// ---------- temporary files in the origin's private storage (OPFS) ----------

const TEMP_DIR = 'waft-incoming'
/** Temporary files a receive is writing, or a download still reads. */
const tempInUse = new Set<string>()
let tempCount = 0
/**
 * Starts the name of every temporary file of this page, which holds a lock of
 * that name while it lives, so other tabs leave its files alone.
 */
const PAGE = `waft-${Date.now()}-${Math.random().toString(36).slice(2)}`
let pageLock: Promise<void> | undefined

function holdPageLock() {
	pageLock ??= new Promise((held) => {
		if (!navigator.locks) return held()
		navigator.locks
			.request(PAGE, () => {
				held()
				return new Promise(() => {})
			})
			.catch(() => held())
	})
	return pageLock
}

type TempWritable = {
	write(chunk: Uint8Array<ArrayBuffer>): Promise<void>
	close(): Promise<void>
	abort(): Promise<void>
}
type TempDir = FileSystemDirectoryHandle & { keys(): AsyncIterable<string> }

/** The private folder for received files, where the browser can write a file in parts. */
async function tempDir(): Promise<TempDir | undefined> {
	const writable =
		typeof FileSystemFileHandle !== 'undefined' &&
		'createWritable' in FileSystemFileHandle.prototype
	if (!writable || !navigator.storage?.getDirectory) return undefined
	try {
		const root = await navigator.storage.getDirectory()
		return (await root.getDirectoryHandle(TEMP_DIR, {
			create: true,
		})) as TempDir
	} catch {
		return undefined
	}
}

/**
 * Deletes temporary files no receive or download uses: those a closed tab left
 * behind, and those of a download that was let go.
 */
export async function clearStaleTempFiles(): Promise<void> {
	const dir = await tempDir()
	if (!dir) return
	try {
		const names: string[] = []
		for await (const name of dir.keys()) names.push(name)
		// Asked after listing, so a page that started meanwhile is seen.
		const open = (await navigator.locks?.query())?.held ?? []
		const stale = names.filter(
			(name) =>
				!tempInUse.has(name) &&
				!open.some((l) => l.name !== PAGE && name.startsWith(`${l.name}.`))
		)
		await Promise.all(
			stale.map((name) => dir.removeEntry(name).catch(() => {}))
		)
	} catch {
		// Another tab may be clearing too; the next start tries again.
	}
}

/** A new temporary file open for writing, or undefined without OPFS. */
async function openTempFile() {
	const dir = await tempDir()
	if (!dir) return undefined
	const name = `${PAGE}.${++tempCount}`
	await holdPageLock()
	// Before it exists: a clearing under way would take it for a stale one.
	tempInUse.add(name)
	try {
		const handle = await dir.getFileHandle(name, { create: true })
		const writable = (await (
			handle as FileSystemFileHandle & {
				createWritable(): Promise<TempWritable>
			}
		).createWritable()) as TempWritable
		return {
			name,
			writable,
			file: () => handle.getFile(),
			remove: async () => {
				tempInUse.delete(name)
				await dir.removeEntry(name).catch(() => {})
			},
		}
	} catch {
		tempInUse.delete(name)
		return undefined
	}
}

/** Chunks gathered before they become one Blob part (browsers keep Blobs on disk). */
const FOLD_EVERY = 16
/** Bytes checksummed between pauses that let the page draw and respond. */
const CRC_YIELD_BYTES = 8 * 1024 * 1024
const yieldToPage = () => new Promise<void>((resolve) => setTimeout(resolve))

/** `files`: how many the receive holds; more than one go into one zip. */
function downloadSink(files: number): BrowserSink {
	const done: ZipEntry[] = []
	// Temporary files behind `done`, deleted if the receive fails.
	const temps: NonNullable<Awaited<ReturnType<typeof openTempFile>>>[] = []
	let open:
		| {
				path: string
				/** Where the file goes as it arrives, when the browser has OPFS. */
				temp?: (typeof temps)[number]
				/** Otherwise: Blob parts, one per FOLD_EVERY chunks, kept flat. */
				parts: Blob[]
				pending: Uint8Array<ArrayBuffer>[]
				crc: number
				size: number
		  }
		| undefined
	const current = () => {
		if (!open) throw new Error('no file is open')
		return open
	}
	// A lone file may stream into the save dialog's file instead.
	let streamed: FileSystemWritableFileStream | undefined
	/** That file's name, once it is picked. */
	let picked: string | undefined
	let asked: Download | undefined
	let first = files === 1
	let sinceYield = 0
	const fold = (file: NonNullable<typeof open>) => {
		if (file.pending.length) file.parts.push(new Blob(file.pending))
		file.pending = []
	}
	return {
		exists: async () => false,
		async open(path) {
			if (first) {
				first = false
				const file = await pickSaveFile(path.split('/').pop() ?? path)
				if (file) {
					streamed = file.writable
					picked = file.name
					return
				}
			}
			const temp = await openTempFile()
			if (temp) temps.push(temp)
			open = { path, temp, parts: [], pending: [], crc: ~0, size: 0 }
		},
		async write(chunk) {
			if (streamed) return streamed.write(chunk)
			const file = current()
			// Only a zip needs the CRC; a lone file downloads as it is.
			if (files !== 1) {
				file.crc = crc32(chunk, file.crc)
				sinceYield += chunk.length
				if (sinceYield >= CRC_YIELD_BYTES) {
					sinceYield = 0
					await yieldToPage()
				}
			}
			file.size += chunk.length
			if (file.temp) return file.temp.writable.write(chunk)
			file.pending.push(chunk)
			if (file.pending.length >= FOLD_EVERY) fold(file)
		},
		async close() {
			if (streamed) {
				await streamed.close()
				streamed = undefined
				return
			}
			const file = current()
			let data: Blob
			if (file.temp) {
				await file.temp.writable.close()
				data = await file.temp.file()
			} else {
				fold(file)
				data = new Blob(file.parts)
			}
			done.push({
				path: file.path,
				data,
				crc: ~file.crc >>> 0,
				size: file.size,
			})
			open = undefined
		},
		async abort() {
			// The browser drops a writable's temporary copy on abort.
			await streamed?.abort().catch(() => {})
			await open?.temp?.writable.abort().catch(() => {})
			await Promise.all(temps.map((temp) => temp.remove()))
			temps.length = 0
			streamed = undefined
			open = undefined
			done.length = 0
		},
		async finish() {
			const [only] = done
			if (!only) return
			const blob = done.length === 1 ? only.data : zip(done)
			asked = {
				url: URL.createObjectURL(blob),
				name:
					done.length === 1
						? (only.path.split('/').pop() ?? only.path)
						: 'Waft files.zip',
				size: blob.size,
				temp: temps.map((temp) => temp.name),
				askedAt: 0,
				until: 0,
			}
			ask(asked)
		},
		landed(id) {
			if (asked) keep(id, asked)
			return picked
		},
	}
}

/** Why a file couldn't be written, and what to do about it. */
function saveError(error: unknown, folder?: string) {
	const name = (error as { name?: unknown } | null)?.name
	if (name === 'QuotaExceededError')
		return t(folder ? 'saveError.folderFull' : 'saveError.full', {
			name: folder ?? '',
		})
	if (name === 'AbortError' && !folder) return t('saveError.dialogClosed')
	if (folder) return t('saveError.folder', { name: folder })
	return error instanceof Error && error.message
		? error.message
		: t('saveError.other')
}

/** `sink`, with the browser's errors said in words that help. */
function explained(sink: BrowserSink, folder?: string): BrowserSink {
	const tell =
		<A extends unknown[]>(run: (...args: A) => Promise<void>) =>
		(...args: A) =>
			run(...args).catch((error) => {
				console.warn("Couldn't save a received file", error)
				throw new Error(saveError(error, folder))
			})
	return {
		...sink,
		open: tell(sink.open),
		write: tell(sink.write),
		close: tell(sink.close),
		finish: tell(sink.finish),
	}
}

/**
 * The sink for a receive of `files` files that's starting now. A receive accepted without a click
 * (my own device) can't ask for the folder again, so when the remembered
 * folder isn't usable and no click said so, `onFallback` gets its name.
 */
export async function createBrowserSink(
	onFallback?: (folder: string) => void,
	files = 1
): Promise<BrowserSink> {
	// A small receive can finish while the permission prompt is still open.
	await permissionPrompt
	const root = await remembered()
	if (root && (await usable(root, false)))
		return explained(folderSink(root), root.name)
	if (root && !clickAsked) onFallback?.(root.name)
	return explained(downloadSink(files))
}

// ---------- a store-only zip, enough to bundle a receive into one download ----------

type ZipEntry = { path: string; data: Blob; crc: number; size: number }

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
	let c = n
	for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
	return c >>> 0
})

/** CRC-32 continued from `crc` (start with ~0, finish with ~crc >>> 0). */
export function crc32(bytes: Uint8Array, crc = ~0): number {
	let c = crc
	for (let i = 0; i < bytes.length; i++)
		c = (CRC_TABLE[(c ^ (bytes[i] as number)) & 0xff] as number) ^ (c >>> 8)
	return c
}

const LIMIT = 0xffffffff

/** A ZIP64 extra field holding `values` (8 bytes each), or nothing without any. */
function zip64Extra(...values: number[]) {
	const extra = new DataView(
		new ArrayBuffer(values.length ? 4 + 8 * values.length : 0)
	)
	if (!values.length) return new Uint8Array(extra.buffer)
	extra.setUint16(0, 1, true)
	extra.setUint16(2, 8 * values.length, true)
	values.forEach((v, i) => extra.setBigUint64(4 + 8 * i, BigInt(v), true))
	return new Uint8Array(extra.buffer)
}

/**
 * Files stored uncompressed (received files are mostly already compressed).
 * A file, an offset or the whole archive past 4 GB gets ZIP64 fields; smaller
 * ones stay plain so every unzip tool opens them.
 */
export function zip(entries: ZipEntry[]): Blob {
	const encoder = new TextEncoder()
	const parts: BlobPart[] = []
	const central: Uint8Array<ArrayBuffer>[] = []
	let offset = 0
	for (const entry of entries) {
		const name = encoder.encode(entry.path)
		const bigFile = entry.size >= LIMIT
		const bigOffset = offset >= LIMIT
		const sizes = bigFile ? [entry.size, entry.size] : []
		const version = bigFile || bigOffset ? 45 : 20
		const localExtra = zip64Extra(...sizes)
		const local = new DataView(new ArrayBuffer(30))
		local.setUint32(0, 0x04034b50, true)
		local.setUint16(4, bigFile ? 45 : 20, true) // version needed
		local.setUint16(6, 0x0800, true) // UTF-8 names
		local.setUint32(14, entry.crc, true)
		local.setUint32(18, bigFile ? LIMIT : entry.size, true)
		local.setUint32(22, bigFile ? LIMIT : entry.size, true)
		local.setUint16(26, name.length, true)
		local.setUint16(28, localExtra.length, true)
		parts.push(local.buffer, name, localExtra, entry.data)

		const extra = zip64Extra(...sizes, ...(bigOffset ? [offset] : []))
		const dir = new DataView(new ArrayBuffer(46 + name.length + extra.length))
		dir.setUint32(0, 0x02014b50, true)
		dir.setUint16(4, version, true)
		dir.setUint16(6, version, true)
		dir.setUint16(8, 0x0800, true)
		dir.setUint32(16, entry.crc, true)
		dir.setUint32(20, bigFile ? LIMIT : entry.size, true)
		dir.setUint32(24, bigFile ? LIMIT : entry.size, true)
		dir.setUint16(28, name.length, true)
		dir.setUint16(30, extra.length, true)
		dir.setUint32(42, bigOffset ? LIMIT : offset, true)
		new Uint8Array(dir.buffer).set(name, 46)
		new Uint8Array(dir.buffer).set(extra, 46 + name.length)
		central.push(new Uint8Array(dir.buffer))
		offset += 30 + name.length + localExtra.length + entry.size
	}
	const dirSize = central.reduce((sum, c) => sum + c.length, 0)
	const big = entries.length >= 0xffff || offset >= LIMIT || dirSize >= LIMIT
	const tail: Uint8Array<ArrayBuffer>[] = []
	if (big) {
		const end64 = new DataView(new ArrayBuffer(56 + 20))
		end64.setUint32(0, 0x06064b50, true)
		end64.setBigUint64(4, 44n, true)
		end64.setUint16(12, 45, true)
		end64.setUint16(14, 45, true)
		end64.setBigUint64(24, BigInt(entries.length), true)
		end64.setBigUint64(32, BigInt(entries.length), true)
		end64.setBigUint64(40, BigInt(dirSize), true)
		end64.setBigUint64(48, BigInt(offset), true)
		// The locator that points at the record above.
		end64.setUint32(56, 0x07064b50, true)
		end64.setBigUint64(64, BigInt(offset + dirSize), true)
		end64.setUint32(72, 1, true)
		tail.push(new Uint8Array(end64.buffer))
	}
	const end = new DataView(new ArrayBuffer(22))
	end.setUint32(0, 0x06054b50, true)
	end.setUint16(8, Math.min(entries.length, 0xffff), true)
	end.setUint16(10, Math.min(entries.length, 0xffff), true)
	end.setUint32(12, Math.min(dirSize, LIMIT), true)
	end.setUint32(16, Math.min(offset, LIMIT), true)
	return new Blob([...parts, ...central, ...tail, end.buffer], {
		type: 'application/zip',
	})
}
