// @vitest-environment node
import { expect, test, vi } from 'vitest'
import { crc32, zip } from './browser-save'

const bytes = (text: string) => new TextEncoder().encode(text)

test('crc32 matches the standard check values', () => {
	expect(~crc32(bytes('hello')) >>> 0).toBe(0x3610a686)
	// Continuing across chunks gives the same result.
	expect(~crc32(bytes('lo'), crc32(bytes('hel'))) >>> 0).toBe(0x3610a686)
})

test('zip lists every entry in its central directory', async () => {
	const entries = ['a.txt', 'Trip/b.txt'].map((path) => {
		const data = bytes(path)
		return {
			path,
			data: new Blob([data]),
			crc: ~crc32(data) >>> 0,
			size: data.length,
		}
	})
	const out = new DataView(await zip(entries).arrayBuffer())
	const end = out.byteLength - 22
	expect(out.getUint32(end, true)).toBe(0x06054b50)
	expect(out.getUint16(end + 10, true)).toBe(2)
	const dirAt = out.getUint32(end + 16, true)
	expect(out.getUint32(dirAt, true)).toBe(0x02014b50)
})

test('a file past 4 GB gets ZIP64 fields, and so does what follows it', async () => {
	// The data Blobs are empty: only the sizes the headers claim matter here.
	const big = 5_000_000_000
	const entries = [
		{ path: 'big.bin', data: new Blob([]), crc: 1, size: big },
		{ path: 'after.txt', data: new Blob([]), crc: 2, size: 3 },
	]
	const out = new DataView(await zip(entries).arrayBuffer())
	const end = out.byteLength - 22
	expect(out.getUint32(end, true)).toBe(0x06054b50)
	// The classic end record points at the ZIP64 one just before it.
	expect(out.getUint32(end + 16, true)).toBe(0xffffffff)
	expect(out.getUint32(end - 20, true)).toBe(0x07064b50)
	const end64 = end - 20 - 56
	expect(out.getUint32(end64, true)).toBe(0x06064b50)
	expect(out.getBigUint64(end64 + 24, true)).toBe(2n) // entries
	const dirSize = Number(out.getBigUint64(end64 + 40, true))
	const dirAt = Number(out.getBigUint64(end64 + 48, true))
	// The offsets are the ones the headers claim, past what this test stores.
	expect(dirAt).toBeGreaterThan(big)
	expect(Number(out.getBigUint64(end - 20 + 8, true))).toBe(dirAt + dirSize)
	// The central directory really sits right before the ZIP64 record.
	const dir = end64 - dirSize
	expect(out.getUint32(dir, true)).toBe(0x02014b50)

	// First entry: sizes live in the extra field.
	expect(out.getUint32(dir + 20, true)).toBe(0xffffffff)
	const nameLen = out.getUint16(dir + 28, true)
	const extra = dir + 46 + nameLen
	expect(out.getUint16(extra, true)).toBe(1)
	expect(out.getBigUint64(extra + 4, true)).toBe(BigInt(big))
	expect(out.getBigUint64(extra + 12, true)).toBe(BigInt(big))

	// Second entry starts past 4 GB: small sizes, offset in the extra field.
	const second = extra + 4 + out.getUint16(extra + 2, true)
	expect(out.getUint32(second, true)).toBe(0x02014b50)
	expect(out.getUint32(second + 20, true)).toBe(3)
	expect(out.getUint32(second + 42, true)).toBe(0xffffffff)
	const extra2 = second + 46 + out.getUint16(second + 28, true)
	expect(out.getUint16(extra2, true)).toBe(1)
	expect(Number(out.getBigUint64(extra2 + 4, true))).toBeGreaterThan(big)
})

test('cancelling the save dialog aborts instead of downloading anyway', async () => {
	vi.resetModules()
	vi.stubGlobal('showSaveFilePicker', () =>
		Promise.reject(new DOMException('cancelled', 'AbortError'))
	)
	Object.defineProperty(navigator, 'userActivation', {
		value: { isActive: true },
		configurable: true,
	})
	try {
		const { createBrowserSink } = await import('./browser-save')
		const sink = await createBrowserSink()
		await expect(sink.open('a.txt')).rejects.toThrow(
			'the save window was closed'
		)
	} finally {
		vi.unstubAllGlobals()
		Reflect.deleteProperty(navigator, 'userActivation')
	}
})

test('a lone file downloads as it is, unzipped', async () => {
	vi.resetModules()
	const downloads: { name: string; blob: Blob }[] = []
	const blobs = new Map<string, Blob>()
	vi.stubGlobal('document', {
		createElement: () => {
			const a = { href: '', download: '', click: () => {} }
			a.click = () =>
				downloads.push({ name: a.download, blob: blobs.get(a.href)! })
			return a
		},
	})
	vi.spyOn(URL, 'createObjectURL').mockImplementation((blob) => {
		const url = `blob:${blobs.size}`
		blobs.set(url, blob as Blob)
		return url
	})
	vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
	try {
		const { createBrowserSink } = await import('./browser-save')
		const sink = await createBrowserSink(undefined, 1)
		await sink.open('Trip/a.txt')
		await sink.write(bytes('hel'))
		await sink.write(bytes('lo'))
		await sink.close()
		await sink.finish()
		expect(downloads.map((d) => d.name)).toEqual(['a.txt'])
		expect(
			new TextDecoder().decode(await downloads[0]!.blob.arrayBuffer())
		).toBe('hello')
	} finally {
		vi.unstubAllGlobals()
		vi.restoreAllMocks()
	}
})

test('a download of several files goes wholly into one zip, none into the save dialog', async () => {
	vi.resetModules()
	const picked: string[] = []
	vi.stubGlobal('showSaveFilePicker', (options: { suggestedName: string }) => {
		picked.push(options.suggestedName)
		return Promise.reject(new Error('the save dialog was opened'))
	})
	Object.defineProperty(navigator, 'userActivation', {
		value: { isActive: true },
		configurable: true,
	})
	const downloads: { name: string; blob: Blob }[] = []
	const blobs = new Map<string, Blob>()
	vi.stubGlobal('document', {
		createElement: () => {
			const a = { href: '', download: '', click: () => {} }
			a.click = () =>
				downloads.push({ name: a.download, blob: blobs.get(a.href)! })
			return a
		},
	})
	vi.spyOn(URL, 'createObjectURL').mockImplementation((blob) => {
		const url = `blob:${blobs.size}`
		blobs.set(url, blob as Blob)
		return url
	})
	vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
	try {
		const { createBrowserSink } = await import('./browser-save')
		const sink = await createBrowserSink(undefined, 2)
		for (const path of ['a.txt', 'Trip/b.txt']) {
			await sink.open(path)
			await sink.write(bytes(path))
			await sink.close()
		}
		await sink.finish()
		expect(picked).toEqual([])
		expect(downloads.map((d) => d.name)).toEqual(['Waft files.zip'])
		const out = new DataView(await downloads[0]!.blob.arrayBuffer())
		// Both files are in the zip's central directory.
		expect(out.getUint16(out.byteLength - 22 + 10, true)).toBe(2)
	} finally {
		vi.unstubAllGlobals()
		vi.restoreAllMocks()
		Reflect.deleteProperty(navigator, 'userActivation')
	}
})
