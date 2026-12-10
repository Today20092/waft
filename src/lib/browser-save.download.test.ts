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

async function receive(files: Record<string, string>) {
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
	return save
}

test('a finished download stays saveable instead of being revoked at once', async () => {
	const save = await receive({ 'a.txt': 'hello' })
	expect(clicks).toEqual([{ href: 'blob:1', download: 'a.txt' }])
	// The old code revoked on the next task.
	await new Promise((resolve) => setTimeout(resolve, 10))
	expect(URL.revokeObjectURL).not.toHaveBeenCalled()
	expect(await read(made[0])).toBe('hello')

	// The browser blocked it, or the person lost it: once more, no new receive.
	expect(save.canSaveAgain()).toBe(true)
	save.saveAgain()
	expect(clicks).toHaveLength(2)
	expect(clicks[1]?.href).toBe('blob:1')

	save.forgetDownload()
	expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:1')
	expect(save.canSaveAgain()).toBe(false)
})

test('the next download lets the previous one go', async () => {
	const save = await receive({ 'a.txt': 'one' })
	const sink = await save.createBrowserSink(undefined, 1)
	await sink.open('b.txt')
	await sink.write(bytes('two'))
	await sink.close()
	await sink.finish()
	expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:1')
	expect(clicks.at(-1)).toEqual({ href: 'blob:2', download: 'b.txt' })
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
	save.forgetDownload()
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
