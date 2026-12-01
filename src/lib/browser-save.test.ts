// @vitest-environment node
import { expect, test } from 'vitest'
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
