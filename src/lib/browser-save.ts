// Where the browser build saves received files: a folder the user picks
// (File System Access API), or else the browser's downloads, zipped when there
// is more than one file.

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

let folder: FileSystemDirectoryHandle | null = null

const picker = (globalThis as { showDirectoryPicker?: DirectoryPicker })
	.showDirectoryPicker

/** Whether this browser can save straight into a folder. */
export const CAN_PICK_FOLDER = typeof picker === 'function'

/**
 * Asks for the folder to save into. Call from a click: the picker needs a user
 * gesture. Returns false if the user cancels; saving then falls back to downloads.
 */
export async function chooseSaveFolder(): Promise<boolean> {
	if (!picker) return false
	try {
		folder = await picker({
			id: 'waft-receive',
			mode: 'readwrite',
			startIn: 'downloads',
		})
		return true
	} catch {
		return false
	}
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
export function createBrowserSink(): BrowserSink {
	return folder ? folderSink(folder) : downloadSink()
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
