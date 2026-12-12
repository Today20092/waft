import { afterEach, beforeEach, expect, test, vi } from 'vitest'

// Downloads without a picked folder or the save dialog (Firefox, Safari, phones).
const bytes = (text: string) => new TextEncoder().encode(text)
// jsdom's Blob has no text().
const read = (blob?: Blob) =>
	new Promise<unknown>((resolve) => {
		const reader = new FileReader()
		reader.onload = () => resolve(reader.result)
		reader.readAsText(blob ?? new Blob())
	})
let clicks: { href: string; download: string }[]
let made: Blob[]

beforeEach(() => {
	vi.resetModules()
	clicks = []
	made = []
	vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
		this: HTMLAnchorElement
	) {
		clicks.push({ href: this.href, download: this.download })
	})
	URL.createObjectURL = vi.fn((blob: Blob) => {
		made.push(blob)
		return `blob:${made.length}`
	})
	URL.revokeObjectURL = vi.fn()
})

afterEach(() => {
	vi.restoreAllMocks()
	vi.unstubAllGlobals()
	vi.useRealTimers()
	Reflect.deleteProperty(navigator, 'storage')
})

async function receive(files: Record<string, string>, id = 't1') {
	const save = await import('./browser-save')
	const sink = await save.createBrowserSink(
		undefined,
		Object.keys(files).length
	)
	for (const [path, text] of Object.entries(files)) {
		await sink.open(path)
		await sink.write(bytes(text))
		await sink.close()
	}
	await sink.finish()
	expect(sink.landed(id), 'a requested download proves no save').toBeUndefined()
	return save
}
const revoked = () => vi.mocked(URL.revokeObjectURL).mock.calls.flat()

test('Save again gives each receive its own file, also after a later one', async () => {
	const save = await receive({ 'a.txt': 'one' }, 'A')
	await receive({ 'a.txt': 'two', 'c.txt': 'three' }, 'B')
	save.saveAgain('A')
	save.saveAgain('B')
	expect(clicks).toEqual([
		{ href: 'blob:1', download: 'a.txt' },
		{ href: 'blob:2', download: 'Waft files.zip' },
		{ href: 'blob:1', download: 'a.txt' },
		{ href: 'blob:2', download: 'Waft files.zip' },
	])
	expect(await read(made[0])).toBe('one')
	expect(await read(made[1])).toContain('two')

	// Done with A: B can still be saved.
	save.forgetDownload('A')
	save.saveAgain('A')
	expect(clicks).toHaveLength(4)
	save.saveAgain('B')
	expect(clicks.at(-1)?.href).toBe('blob:2')
})

test('a dismissed download is not cut short, and goes soon after', async () => {
	vi.useFakeTimers()
	const save = await receive({ 'a.txt': 'hello' })
	const heard = vi.fn()
	save.onKeptDownloads(heard)
	save.forgetDownload('t1')
	expect(heard).toHaveBeenCalledOnce()
	expect(save.keptUntil('t1')).toBeUndefined()
	vi.advanceTimersByTime(59_000)
	expect(revoked()).toEqual([])
	vi.advanceTimersByTime(2_000)
	expect(revoked()).toEqual(['blob:1'])
})

test('a download is kept half an hour after it was last asked for', async () => {
	vi.useFakeTimers()
	const save = await receive({ 'a.txt': 'hello' })
	vi.advanceTimersByTime(29 * 60_000)
	save.saveAgain('t1')
	vi.advanceTimersByTime(29 * 60_000)
	expect(save.keptUntil('t1')).toBe(Date.now() + 60_000)
	vi.advanceTimersByTime(61_000)
	expect(save.keptUntil('t1')).toBeUndefined()
	expect(revoked()).toEqual(['blob:1'])
})

test('only the newest five are kept', async () => {
	const save = await receive({ 'a.txt': '1' }, '1')
	for (const id of ['2', '3', '4', '5', '6']) await receive({ 'a.txt': id }, id)
	const kept = ['1', '2', '6'].map((id) => save.keptUntil(id) !== undefined)
	expect(kept).toEqual([false, true, true])
})

test('closing the page lets everything go at once', async () => {
	const save = await receive({ 'a.txt': '1' }, 'A')
	await receive({ 'b.txt': '2' }, 'B')
	save.forgetDownload('A')
	window.dispatchEvent(new Event('pagehide'))
	expect(save.keptUntil('B')).toBeUndefined()
	expect(revoked()).toEqual(expect.arrayContaining(['blob:1', 'blob:2']))
})

test('the file picked in the save window counts as saved only once it closes', async () => {
	let close = async () => {}
	const picker = vi.fn(async () => ({
		name: 'mine.txt',
		createWritable: async () => ({
			write: async () => {},
			close: () => close(),
			abort: async () => {},
		}),
	}))
	vi.stubGlobal('showSaveFilePicker', picker)
	Object.defineProperty(navigator, 'userActivation', {
		value: { isActive: true },
		configurable: true,
	})
	try {
		const save = await import('./browser-save')
		const sink = await save.createBrowserSink(undefined, 1)
		await sink.open('a.txt')
		await sink.close()
		await sink.finish()
		expect(sink.landed('t1')).toBe('mine.txt')
		expect(save.keptUntil('t1')).toBeUndefined()
		expect(clicks).toEqual([])

		close = () => Promise.reject(new DOMException('', 'QuotaExceededError'))
		const full = await save.createBrowserSink(undefined, 1)
		await full.open('a.txt')
		await expect(full.close()).rejects.toThrow(/out of space/)

		picker.mockRejectedValueOnce(new DOMException('', 'AbortError'))
		const cancelled = await save.createBrowserSink(undefined, 1)
		await expect(cancelled.open('a.txt')).rejects.toThrow(/window was closed/)
	} finally {
		Reflect.deleteProperty(navigator, 'userActivation')
	}
})

test('many chunks in memory make one flat Blob with every byte', async () => {
	const save = await import('./browser-save')
	const sink = await save.createBrowserSink(undefined, 1)
	await sink.open('big.bin')
	for (let i = 0; i < 40; i++) await sink.write(bytes(String(i % 10)))
	await sink.close()
	await sink.finish()
	expect(await read(made[0])).toBe('0123456789'.repeat(4))
})

/** An origin-private file system in memory, enough for the sink. */
function fakeOpfs() {
	const entries = new Map<string, Uint8Array[]>()
	class Handle {
		constructor(readonly name: string) {}
		async createWritable() {
			const parts: Uint8Array[] = []
			return {
				write: async (chunk: Uint8Array) => void parts.push(chunk),
				close: async () => void entries.set(this.name, parts),
				abort: async () => {},
			}
		}
		async getFile() {
			return new File((entries.get(this.name) ?? []) as BlobPart[], this.name)
		}
	}
	const dir = {
		getFileHandle: async (name: string) => {
			if (!entries.has(name)) entries.set(name, [])
			return new Handle(name)
		},
		removeEntry: async (name: string) => void entries.delete(name),
		async *keys() {
			yield* [...entries.keys()]
		},
	}
	vi.stubGlobal('FileSystemFileHandle', Handle)
	Object.defineProperty(navigator, 'storage', {
		value: {
			getDirectory: async () => ({ getDirectoryHandle: async () => dir }),
		},
		configurable: true,
	})
	return entries
}

test('with OPFS, chunks go to a temporary file, deleted once the download is let go', async () => {
	const entries = fakeOpfs()
	const save = await receive({ 'a.txt': 'from disk' })
	expect(entries.size).toBe(1)
	expect(await read(made[0])).toBe('from disk')
	save.forgetDownload('t1')
	expect(entries.size, 'the browser may still read it').toBe(1)
	window.dispatchEvent(new Event('pagehide'))
	await vi.waitFor(() => expect(entries.size).toBe(0))
})

test('a failed receive leaves no temporary file behind', async () => {
	const entries = fakeOpfs()
	const save = await import('./browser-save')
	const sink = await save.createBrowserSink(undefined, 2)
	await sink.open('a.txt')
	await sink.write(bytes('a'))
	await sink.close()
	await sink.open('b.txt')
	await sink.abort()
	expect(entries.size).toBe(0)
	expect(clicks).toEqual([])
})

test('startup clears temporary files a closed tab left behind', async () => {
	const entries = fakeOpfs()
	entries.set('old', [bytes('stale')])
	const save = await import('./browser-save')
	await save.clearStaleTempFiles()
	expect(entries.has('old')).toBe(false)
})

test("another open tab's temporary files stay", async () => {
	const entries = fakeOpfs()
	entries.set('waft-other.1', [bytes('theirs')])
	entries.set('waft-closed.1', [bytes('stale')])
	Object.defineProperty(navigator, 'locks', {
		value: { query: async () => ({ held: [{ name: 'waft-other' }] }) },
		configurable: true,
	})
	try {
		const save = await import('./browser-save')
		await save.clearStaleTempFiles()
		expect([...entries.keys()]).toEqual(['waft-other.1'])
	} finally {
		Reflect.deleteProperty(navigator, 'locks')
	}
})
