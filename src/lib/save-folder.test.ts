// @vitest-environment node
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

/** Just enough IndexedDB for one store. Rows outlive a "reload", like the disk. */
function fakeIndexedDb() {
	const rows = new Map<string, unknown>()
	const reply = (result: unknown) => {
		const req: { result: unknown; onsuccess?: () => void } = { result }
		queueMicrotask(() => req.onsuccess?.())
		return req
	}
	const store = {
		get: (key: string) => reply(rows.get(key)),
		put: (value: unknown, key: string) => reply(rows.set(key, value) && key),
		delete: (key: string) => reply(rows.delete(key) && undefined),
	}
	const db = {
		createObjectStore() {},
		transaction: () => ({ objectStore: () => store }),
		close() {},
	}
	return { open: () => reply(db) }
}

function fakeFolder() {
	const folder = {
		name: 'Photos',
		written: [] as string[],
		// What the browser holds now, and what the user answers when asked.
		permission: 'granted' as PermissionState,
		answer: 'granted' as PermissionState,
		requestPermission: async () => {
			folder.permission = folder.answer
			return folder.permission
		},
		gone: false,
		/** Writing is refused, and `there` was in the folder before. */
		full: false,
		there: [] as string[],
		keys: () => ({
			next: async () => {
				if (folder.gone) throw new DOMException('', 'NotFoundError')
				return { done: true }
			},
		}),
		/** Sub-folders that exist, and those a probe or a receive created. */
		dirs: new Set<string>(),
		created: [] as string[],
		getDirectoryHandle: async (
			name: string,
			options?: { create?: boolean }
		) => {
			if (!folder.dirs.has(name)) {
				if (!options?.create) throw new DOMException('', 'NotFoundError')
				folder.dirs.add(name)
				folder.created.push(name)
			}
			return {
				getFileHandle: async (_: string, create?: { create?: boolean }) => {
					if (!create?.create) throw new DOMException('', 'NotFoundError')
					return { createWritable: async () => ({}) }
				},
			}
		},
		getFileHandle: async (name: string, options?: { create?: boolean }) => {
			if (!options?.create && !folder.there.includes(name))
				throw new DOMException('', 'NotFoundError')
			if (options?.create) folder.written.push(name)
			return {
				createWritable: async () => {
					if (folder.full) throw new DOMException('', 'QuotaExceededError')
					return { write: async () => {}, close: async () => {} }
				},
			}
		},
		removeEntry: async (name: string) => {
			folder.written = folder.written.filter((n) => n !== name)
		},
		queryPermission: async () => folder.permission,
	}
	return folder
}

/** A fresh page: module state is gone, IndexedDB is not. */
async function load() {
	vi.resetModules()
	return await import('./browser-save')
}

type Page = Awaited<ReturnType<typeof load>>

async function receive(page: Page, name: string) {
	const sink = await page.createBrowserSink()
	await sink.open(name)
	await sink.write(new Uint8Array(3))
	await sink.close()
}

let folder: ReturnType<typeof fakeFolder>

beforeEach(() => {
	folder = fakeFolder()
	vi.stubGlobal('indexedDB', fakeIndexedDb())
	vi.stubGlobal('showDirectoryPicker', async () => folder)
})
afterEach(() => vi.unstubAllGlobals())

test('a picked folder is still the destination after a reload', async () => {
	await (await load()).chooseSaveFolder()

	const page = await load()
	expect(await page.saveFolderName()).toBe('Photos')
	await receive(page, 'a.jpg')
	expect(folder.written).toEqual(['a.jpg'])
})

test('a file the folder refuses to open for writing leaves no empty one', async () => {
	const page = await load()
	await page.chooseSaveFolder()
	folder.full = true
	const sink = await page.createBrowserSink()
	await expect(sink.open('new.jpg')).rejects.toThrow()
	expect(folder.written).toEqual([])

	// One that was there already is not deleted.
	folder.there = ['old.jpg']
	folder.written = ['old.jpg']
	await expect(sink.open('old.jpg')).rejects.toThrow()
	expect(folder.written).toEqual(['old.jpg'])
})

test('a click asks again, and the receive it starts waits for the answer', async () => {
	await (await load()).chooseSaveFolder()
	folder.permission = 'prompt'

	const page = await load()
	// Not awaited: the click handler starts the receive right away.
	const asked = page.allowSaveFolder()
	await receive(page, 'a.jpg')
	expect(await asked).toBeUndefined()
	expect(folder.written).toEqual(['a.jpg'])
})

test('a refused folder, or one that is gone, falls back to downloads', async () => {
	await (await load()).chooseSaveFolder()

	folder.permission = 'prompt'
	folder.answer = 'denied'
	const refused = await load()
	expect(await refused.allowSaveFolder()).toBe('Photos')
	await receive(refused, 'a.jpg')

	// Deleted or moved since it was picked.
	folder.permission = 'granted'
	folder.gone = true
	const deleted = await load()
	expect(await deleted.allowSaveFolder()).toBe('Photos')
	await receive(deleted, 'b.jpg')

	expect(folder.written).toEqual([])
})

test('without the picker API, or with storage blocked, saving goes to downloads', async () => {
	await (await load()).chooseSaveFolder()

	vi.stubGlobal('showDirectoryPicker', undefined)
	const noApi = await load()
	expect(await noApi.saveFolderName()).toBeUndefined()
	await receive(noApi, 'a.jpg')

	vi.stubGlobal('showDirectoryPicker', async () => folder)
	vi.stubGlobal('indexedDB', {
		open: () => {
			throw new DOMException('', 'SecurityError')
		},
	})
	const blocked = await load()
	expect(await blocked.saveFolderName()).toBeUndefined()
	await receive(blocked, 'b.jpg')
	expect(folder.written).toEqual([])
	// A pick still works for this visit, even though it can't be remembered.
	expect(await blocked.chooseSaveFolder()).toBe('Photos')
	await receive(blocked, 'c.jpg')
	expect(folder.written).toEqual(['c.jpg'])
})

test('the user can go back to downloads, and it stays that way', async () => {
	const first = await load()
	await first.chooseSaveFolder()
	await first.forgetSaveFolder()
	await receive(first, 'a.jpg')

	const page = await load()
	expect(await page.saveFolderName()).toBeUndefined()
	await receive(page, 'b.jpg')
	expect(folder.written).toEqual([])
})

test('asking whether a file exists creates no folders', async () => {
	await (await load()).chooseSaveFolder()
	const sink = await (await load()).createBrowserSink()

	expect(await sink.exists('Trip/a.jpg')).toBe(false)
	expect(folder.created).toEqual([])
	// Saving into it does create the folder.
	await sink.open('Trip/a.jpg')
	expect(folder.created).toEqual(['Trip'])
})

test('an offer accepted without a click says when the folder needs permission again', async () => {
	await (await load()).chooseSaveFolder()
	folder.permission = 'prompt'

	// After a reload nothing has asked yet, and an auto-accepted offer can't.
	const page = await load()
	const unavailable = vi.fn()
	const sink = await page.createBrowserSink(unavailable)
	expect(unavailable).toHaveBeenCalledExactlyOnceWith('Photos')
	await sink.open('a.jpg')
	expect(folder.written).toEqual([])
})

test('a folder the user was just asked about is not warned about twice', async () => {
	await (await load()).chooseSaveFolder()
	folder.permission = 'prompt'
	folder.answer = 'denied'

	const page = await load()
	expect(await page.allowSaveFolder()).toBe('Photos')
	const unavailable = vi.fn()
	await page.createBrowserSink(unavailable)
	expect(unavailable).not.toHaveBeenCalled()
})

test('a save into the folder says where it went; a lost folder says what to do', async () => {
	const page = await load()
	await page.chooseSaveFolder()
	const sink = await page.createBrowserSink()
	await sink.open('a.jpg')
	await sink.close()
	await sink.finish()
	expect(sink.landed('t1')).toBe('Photos')
	expect(page.keptUntil('t1')).toBeUndefined()

	const lost = await page.createBrowserSink()
	const refuse = async () => {
		throw new DOMException('', 'NotAllowedError')
	}
	folder.getFileHandle = refuse
	await expect(lost.open('b.jpg')).rejects.toThrow(/Photos.*Choose the folder/)
})

test('a name another receive took since the core asked is kept beside it', async () => {
	const page = await load()
	await page.chooseSaveFolder()
	const sink = await page.createBrowserSink()
	expect(await sink.exists('a.b.jpg')).toBe(false)
	folder.there = ['a.b.jpg', 'a.b (1).jpg']
	await sink.open('a.b.jpg')
	expect(folder.written).toEqual(['a.b (2).jpg'])

	// Replacing a file the core asked about still replaces it.
	const replacing = await page.createBrowserSink()
	expect(await replacing.exists('a.b.jpg')).toBe(true)
	await replacing.open('a.b.jpg')
	expect(folder.written, 'no new file beside it').toHaveLength(1)
})
