import { expect, test, vi } from 'vitest'

// A drop whose entries the browser can't walk: its files are registered as is.
const drop = (...names: string[]) =>
	({
		items: names.map(() => ({ kind: 'file', webkitGetAsEntry: () => null })),
		files: names.map((n) => new File([n], n)),
	}) as unknown as DataTransfer

// Node's own `localStorage` hides jsdom's; give the module a plain one.
const store = new Map<string, string>()
vi.stubGlobal('localStorage', {
	getItem: (key: string) => store.get(key) ?? null,
	setItem: (key: string, value: string) => store.set(key, value),
})

const handleOf = (item: { source: unknown }) =>
	(item.source as { kind: 'browser'; handle: number }).handle

test('a handle saved before a reload never names a file picked after it', async () => {
	const before = await import('./browser-files')
	const [old] = await before.droppedItems(drop('secret.txt'))
	expect(before.browserFile(handleOf(old))).toBeInstanceOf(File)

	// A reload: the module's map and counter start again, storage stays.
	vi.resetModules()
	const after = await import('./browser-files')
	expect(after.browserFile(handleOf(old))).toBeUndefined()
	const picked = await after.droppedItems(drop('a.txt', 'b.txt'))
	for (const item of picked) expect(handleOf(item)).not.toBe(handleOf(old))
	// The saved handle still names nothing, so the core fails it as filesGone.
	expect(after.browserFile(handleOf(old))).toBeUndefined()
})
