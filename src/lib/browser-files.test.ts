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

test('a send done with its files lets them go, but keeps what is still selected', async () => {
	vi.resetModules()
	const files = await import('./browser-files')
	const [a, b] = await files.droppedItems(drop('a.txt', 'b.txt'))
	files.releaseBrowserFiles([b])
	expect(files.browserFile(handleOf(a))).toBeUndefined()
	expect(files.browserFile(handleOf(b))).toBeInstanceOf(File)
	files.releaseBrowserFiles([])
	expect(files.browserFile(handleOf(b))).toBeUndefined()
})

test('picking ends when the dialog closes, also without the cancel event', async () => {
	vi.useFakeTimers()
	try {
		const { pickBrowserFiles } = await import('./browser-files')
		vi.spyOn(HTMLInputElement.prototype, 'click').mockImplementation(() => {})
		const picked = pickBrowserFiles(false)
		// The dialog closed with nothing picked: the page gets focus back.
		window.dispatchEvent(new Event('focus'))
		await vi.advanceTimersByTimeAsync(1000)
		await expect(picked).resolves.toEqual([])
	} finally {
		vi.useRealTimers()
		vi.restoreAllMocks()
	}
})

test('a folder still arrives after a long Chrome upload confirmation', async () => {
	vi.useFakeTimers()
	try {
		const { pickBrowserFiles } = await import('./browser-files')
		const click = vi
			.spyOn(HTMLInputElement.prototype, 'click')
			.mockImplementation(() => {})
		const picked = pickBrowserFiles(true)
		const input = click.mock.instances[0] as HTMLInputElement

		// Chrome on macOS returns focus before asking about the folder's files.
		window.dispatchEvent(new Event('focus'))
		await vi.advanceTimersByTimeAsync(5000)
		const file = new File(['hello'], 'note.txt')
		Object.defineProperty(file, 'webkitRelativePath', {
			value: 'Trip/note.txt',
		})
		Object.defineProperty(input, 'files', { value: [file] })
		input.dispatchEvent(new Event('change'))
		await expect(picked).resolves.toMatchObject([
			{ name: 'Trip', files: 1, size: 5 },
		])
	} finally {
		vi.useRealTimers()
		vi.restoreAllMocks()
	}
})

test('cancelling the folder picker returns an empty selection', async () => {
	try {
		const { pickBrowserFiles } = await import('./browser-files')
		vi.spyOn(HTMLInputElement.prototype, 'click').mockImplementation(function (
			this: HTMLInputElement
		) {
			this.dispatchEvent(new Event('cancel'))
		})
		await expect(pickBrowserFiles(true)).resolves.toEqual([])
	} finally {
		vi.restoreAllMocks()
	}
})
