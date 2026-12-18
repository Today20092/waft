// Device colours and unpaired animal placeholders share a stable seed.
export function hashOf(text: string): number {
	let h = 0x811c9dc5
	for (const c of text) h = Math.imul(h ^ c.codePointAt(0)!, 0x01000193)
	return h >>> 0
}
