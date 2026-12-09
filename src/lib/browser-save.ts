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
		return await handle.createWritable()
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
	return {
		async exists(path) {
			const parent = await parentOf(root, path, false)
			return parent ? there(parent.dir, parent.name) : false
		},
		async open(path) {
			const { dir, name } = (await parentOf(root, path, true))!
			let existed = true
			const handle = await dir.getFileHandle(name).catch(() => {
				existed = false
				return dir.getFileHandle(name, { create: true })
			})
			// The browser writes to a temporary copy and swaps it in on close.
			open = { writable: await handle.createWritable(), dir, name, existed }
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
	}
}

function download(blob: Blob, name: string) {
	const url = URL.createObjectURL(blob)
	const a = document.createElement('a')
	a.href = url
	a.download = name
	a.click()
	// The download has its own reference by the next task.
	setTimeout(() => URL.revokeObjectURL(url), 0)
}

/** Chunks gathered before they are folded into the Blob (browsers keep Blobs on disk). */
const FOLD_EVERY = 16

/** `files`: how many the receive holds; more than one go into one zip. */
function downloadSink(files: number): BrowserSink {
	const done: ZipEntry[] = []
	let open:
		| {
				path: string
				data: Blob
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
	let first = files === 1
	const fold = (file: NonNullable<typeof open>) => {
		file.data = new Blob([file.data, ...file.pending])
		file.pending = []
	}
	return {
		exists: async () => false,
		async open(path) {
			if (first) {
				first = false
				streamed = await pickSaveFile(path.split('/').pop() ?? path)
				if (streamed) return
			}
			open = { path, data: new Blob([]), pending: [], crc: ~0, size: 0 }
		},
		async write(chunk) {
			if (streamed) return streamed.write(chunk)
			const file = current()
			file.pending.push(chunk)
			// Only a zip needs the CRC; a lone file downloads as it is.
			if (files !== 1) file.crc = crc32(chunk, file.crc)
			file.size += chunk.length
			if (file.pending.length >= FOLD_EVERY) fold(file)
		},
		async close() {
			if (streamed) {
				await streamed.close()
				streamed = undefined
				return
			}
			const file = current()
			fold(file)
			done.push({
				path: file.path,
				data: file.data,
				crc: ~file.crc >>> 0,
				size: file.size,
			})
			open = undefined
		},
		async abort() {
			// The browser drops a writable's temporary copy on abort.
			await streamed?.abort().catch(() => {})
			streamed = undefined
			open = undefined
			done.length = 0
		},
		async finish() {
			const [only] = done
			if (done.length === 1 && only)
				download(only.data, only.path.split('/').pop() ?? only.path)
			else if (done.length) download(zip(done), 'Waft files.zip')
		},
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
	if (root && (await usable(root, false))) return folderSink(root)
	if (root && !clickAsked) onFallback?.(root.name)
	return downloadSink(files)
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
