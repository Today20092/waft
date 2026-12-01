// Where the browser build saves received files: a folder the user picks
// (File System Access API, remembered in IndexedDB), or else the browser's
// downloads, zipped when there is more than one file.

import { request } from './idb'

type DirectoryPicker = (options?: {
	id?: string
	mode?: 'read' | 'readwrite'
	startIn?: 'downloads'
}) => Promise<FileSystemDirectoryHandle>

/** One received file being written. */
export type SinkFile = {
	write(chunk: Uint8Array<ArrayBuffer>): Promise<void>
	close(): Promise<void>
}

/** A receive's destination. Paths use `/` ("Trip/a.jpg"). */
export type BrowserSink = {
	/** Whether a file already exists there, so the core can ask keep both or replace. */
	exists(path: string): Promise<boolean>
	file(path: string): Promise<SinkFile>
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

let asked: Promise<unknown> = Promise.resolve()

/**
 * Call from the click that starts a receive: after a reload the browser wants the
 * user's OK for the remembered folder again, and only asks during a click.
 * Resolves to the folder's name if files will go to downloads instead.
 */
export function allowSaveFolder(): Promise<string | undefined> {
	const answer = remembered().then(async (root) =>
		root && !(await usable(root, true)) ? root.name : undefined
	)
	asked = answer
	return answer
}

async function parentOf(root: FileSystemDirectoryHandle, path: string) {
	const parts = path.split('/').filter((p) => p && p !== '.' && p !== '..')
	const name = parts.pop() ?? 'file'
	let dir = root
	for (const part of parts)
		dir = await dir.getDirectoryHandle(part, { create: true })
	return { dir, name }
}

function folderSink(root: FileSystemDirectoryHandle): BrowserSink {
	return {
		async exists(path) {
			const { dir, name } = await parentOf(root, path)
			return dir.getFileHandle(name).then(
				() => true,
				() => false
			)
		},
		async file(path) {
			const { dir, name } = await parentOf(root, path)
			const handle = await dir.getFileHandle(name, { create: true })
			const writable = await handle.createWritable()
			return {
				write: (chunk) => writable.write(chunk),
				close: () => writable.close(),
			}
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

function downloadSink(): BrowserSink {
	const done: ZipEntry[] = []
	return {
		exists: async () => false,
		async file(path) {
			const parts: Uint8Array<ArrayBuffer>[] = []
			let crc = ~0
			let size = 0
			return {
				async write(chunk) {
					parts.push(chunk)
					crc = crc32(chunk, crc)
					size += chunk.length
				},
				async close() {
					done.push({ path, data: new Blob(parts), crc: ~crc >>> 0, size })
				},
			}
		},
		async finish() {
			const [only] = done
			if (done.length === 1 && only)
				download(only.data, only.path.split('/').pop() ?? only.path)
			else if (done.length) download(zip(done), 'Waft files.zip')
		},
	}
}

/** The sink for a receive that's starting now. */
export async function createBrowserSink(): Promise<BrowserSink> {
	// A small receive can finish while the permission prompt is still open.
	await asked
	const root = await remembered()
	return root && (await usable(root, false)) ? folderSink(root) : downloadSink()
}

// ---------- a store-only zip, enough to bundle a receive into one download ----------

export type ZipEntry = { path: string; data: Blob; crc: number; size: number }

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
	let c = n
	for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
	return c >>> 0
})

/** CRC-32 continued from `crc` (start with ~0, finish with ~crc >>> 0). */
export function crc32(bytes: Uint8Array, crc = ~0): number {
	let c = crc
	for (const b of bytes) c = (CRC_TABLE[(c ^ b) & 0xff] as number) ^ (c >>> 8)
	return c
}

/**
 * Files stored uncompressed (received files are mostly already compressed).
 * shortcut: no ZIP64, so each file and the whole zip must stay under 4 GB; pick
 * a folder (File System Access) for bigger receives, or add ZIP64 if that's common.
 */
export function zip(entries: ZipEntry[]): Blob {
	const encoder = new TextEncoder()
	const parts: BlobPart[] = []
	const central: Uint8Array<ArrayBuffer>[] = []
	let offset = 0
	for (const entry of entries) {
		const name = encoder.encode(entry.path)
		const local = new DataView(new ArrayBuffer(30))
		local.setUint32(0, 0x04034b50, true)
		local.setUint16(4, 20, true) // version needed
		local.setUint16(6, 0x0800, true) // UTF-8 names
		local.setUint32(14, entry.crc, true)
		local.setUint32(18, entry.size, true)
		local.setUint32(22, entry.size, true)
		local.setUint16(26, name.length, true)
		parts.push(local.buffer, name, entry.data)

		const dir = new DataView(new ArrayBuffer(46 + name.length))
		dir.setUint32(0, 0x02014b50, true)
		dir.setUint16(4, 20, true)
		dir.setUint16(6, 20, true)
		dir.setUint16(8, 0x0800, true)
		dir.setUint32(16, entry.crc, true)
		dir.setUint32(20, entry.size, true)
		dir.setUint32(24, entry.size, true)
		dir.setUint16(28, name.length, true)
		dir.setUint32(42, offset, true)
		new Uint8Array(dir.buffer).set(name, 46)
		central.push(new Uint8Array(dir.buffer))
		offset += 30 + name.length + entry.size
	}
	const dirSize = central.reduce((sum, c) => sum + c.length, 0)
	const end = new DataView(new ArrayBuffer(22))
	end.setUint32(0, 0x06054b50, true)
	end.setUint16(8, entries.length, true)
	end.setUint16(10, entries.length, true)
	end.setUint32(12, dirSize, true)
	end.setUint32(16, offset, true)
	return new Blob([...parts, ...central, end.buffer], {
		type: 'application/zip',
	})
}
