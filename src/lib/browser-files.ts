import type { SendItem } from '@/core'

// Browser `File`s picked for sending, by the handle the core refers to them with.
const files = new Map<number, File>()
let next = 1

/**
 * Registers picked files and describes them for the core. A file inside a
 * picked or dropped folder is named by its path in that folder ("Trip/a.jpg").
 */
export function registerBrowserFiles(
	picked: Iterable<File>,
	paths?: string[]
): SendItem[] {
	return [...picked].map((file, i) => {
		const handle = next++
		files.set(handle, file)
		return {
			name: paths?.[i] || file.webkitRelativePath || file.name,
			size: file.size,
			files: null,
			source: { kind: 'browser', handle },
		}
	})
}

/** Asks the browser for files (or one folder's files) through a hidden input. */
export function pickBrowserFiles(
	directory: boolean,
	media = false
): Promise<SendItem[]> {
	return new Promise((resolve) => {
		const input = document.createElement('input')
		input.type = 'file'
		input.multiple = true
		input.webkitdirectory = directory
		if (media) input.accept = 'image/*,video/*'
		input.addEventListener('change', () =>
			resolve(registerBrowserFiles(input.files ?? []))
		)
		input.addEventListener('cancel', () => resolve([]))
		input.click()
	})
}

/** The file behind a handle, for the browser core to read with `slice()`. */
// TODO(waft): the wasm Platform's `open_item` reads through this once Transfer
// imports files; release handles when a send finishes.
export function browserFile(handle: number): File | undefined {
	return files.get(handle)
}

function readEntries(
	dir: FileSystemDirectoryEntry
): Promise<FileSystemEntry[]> {
	const reader = dir.createReader()
	const all: FileSystemEntry[] = []
	// readEntries returns at most ~100 entries per call; read until it's empty.
	return new Promise((resolve, reject) => {
		const more = () =>
			reader.readEntries((batch) => {
				if (!batch.length) return resolve(all)
				all.push(...batch)
				more()
			}, reject)
		more()
	})
}

async function walk(
	entry: FileSystemEntry,
	out: { files: File[]; paths: string[] }
): Promise<void> {
	if (entry.isFile) {
		const file = await new Promise<File>((resolve, reject) =>
			(entry as FileSystemFileEntry).file(resolve, reject)
		)
		out.files.push(file)
		out.paths.push(entry.fullPath.replace(/^\//, ''))
	} else if (entry.isDirectory) {
		for (const child of await readEntries(entry as FileSystemDirectoryEntry))
			await walk(child, out)
	}
}

/** Files and whole folders dropped on the page, as items for the core. */
export async function droppedItems(data: DataTransfer): Promise<SendItem[]> {
	// Entries must be taken synchronously, before the drop event returns.
	const entries = [...data.items]
		.filter((item) => item.kind === 'file')
		.map((item) => item.webkitGetAsEntry())
	if (entries.some((e) => !e)) return registerBrowserFiles(data.files)
	const out = { files: [] as File[], paths: [] as string[] }
	for (const entry of entries) if (entry) await walk(entry, out)
	return registerBrowserFiles(out.files, out.paths)
}
