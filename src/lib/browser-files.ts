import type { SendItem } from '@/core'

/** A picked or dropped folder: its files, each under its own handle. */
export interface BrowserFolder {
	name: string
	files: SendItem[]
}

// Browser `File`s and folders picked for sending, by the handle the core
// refers to them with.
const files = new Map<number, File | BrowserFolder>()
// Handles keep counting across reloads, in the same localStorage the core
// keeps the Outbox and History in: a handle saved before a reload then names
// nothing (the send fails as `filesGone`) instead of a file picked since (#440).
const NEXT_KEY = 'waft.nextFileHandle'
// Without storage the core keeps nothing across reloads either; a random
// start just keeps handles apart from any earlier page.
let next = 1 + Math.floor(Math.random() * 2 ** 30)

function register(entry: File | BrowserFolder, item: Omit<SendItem, 'source'>) {
	const handle = next++
	files.set(handle, entry)
	return { ...item, source: { kind: 'browser', handle } } satisfies SendItem
}

/**
 * Registers picked files and describes them for the core. The files of a
 * picked or dropped folder (paths like "Trip/a.jpg") become one folder item,
 * as the core describes a folder on desktop and Android.
 */
function registerBrowserFiles(
	picked: Iterable<File>,
	paths?: string[]
): SendItem[] {
	// One storage read and write per pick, not per file.
	try {
		next = Math.max(next, Number(localStorage.getItem(NEXT_KEY)) || 0)
	} catch {}
	const items: SendItem[] = []
	const folders = new Map<string, BrowserFolder>()
	for (const [i, file] of [...picked].entries()) {
		const path = paths?.[i] || file.webkitRelativePath || file.name
		const slash = path.indexOf('/')
		const item = { name: path.slice(slash + 1), size: file.size, files: null }
		if (slash < 0) {
			items.push(register(file, item))
			continue
		}
		const top = path.slice(0, slash)
		let folder = folders.get(top)
		if (!folder) {
			folder = { name: top, files: [] }
			folders.set(top, folder)
			items.push(register(folder, { name: top, size: 0, files: 0 }))
		}
		folder.files.push(register(file, item))
	}
	try {
		localStorage.setItem(NEXT_KEY, String(next))
	} catch {}
	return items.map((item) => {
		const folder = item.files == null ? undefined : folders.get(item.name)
		if (!folder) return item
		const size = folder.files.reduce((sum, f) => sum + f.size, 0)
		return { ...item, size, files: folder.files.length }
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
		let settled = false
		const settle = (items: SendItem[]) => {
			if (settled) return
			settled = true
			window.removeEventListener('focus', onFocus)
			resolve(items)
		}
		// Browsers without the input's `cancel` event: the page gets focus back
		// when the dialog closes, and `change` follows soon after a pick.
		const onFocus = () =>
			setTimeout(() => {
				if (!input.files?.length) settle([])
			}, PICK_SETTLE_MS)
		input.addEventListener('change', () =>
			settle(registerBrowserFiles(input.files ?? []))
		)
		input.addEventListener('cancel', () => settle([]))
		// Chrome on macOS returns focus while the folder confirmation is still open.
		// Wait for change or cancel there, however long the confirmation takes.
		if (!directory || !('oncancel' in input)) {
			window.addEventListener('focus', onFocus)
		}
		input.click()
	})
}

/** How long after the page regains focus a pick can still arrive. */
const PICK_SETTLE_MS = 1000

/** The file or folder behind a handle, for the browser core to read. */
export function browserFile(handle: number): File | BrowserFolder | undefined {
	return files.get(handle)
}

/**
 * Lets go of every picked file that none of `keep` names (a folder keeps its
 * files), once a send is done with it: the selection was cleared or sent and
 * no Outbox entry waits to send it later.
 */
export function releaseBrowserFiles(keep: Iterable<SendItem>) {
	const kept = new Set<number>()
	const mark = (item: SendItem) => {
		if (item.source?.kind !== 'browser') return
		kept.add(item.source.handle)
		const entry = files.get(item.source.handle)
		if (entry && !(entry instanceof File)) entry.files.forEach(mark)
	}
	for (const item of keep) mark(item)
	for (const handle of files.keys()) if (!kept.has(handle)) files.delete(handle)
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
