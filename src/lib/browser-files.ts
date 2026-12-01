import type { SendItem } from '@/core'

// Browser `File`s picked for sending, by the handle the core refers to them with.
const files = new Map<number, File>()
let next = 1

/** Registers picked files and describes them for the core. */
export function registerBrowserFiles(picked: Iterable<File>): SendItem[] {
	return [...picked].map((file) => {
		const handle = next++
		files.set(handle, file)
		return {
			name: file.name,
			size: file.size,
			source: { kind: 'browser', handle },
		}
	})
}

// TODO(waft): the wasm Platform adapter reads files through this registry when
// Transfer sends from the browser; release handles when a send finishes.
export function browserFile(handle: number): File | undefined {
	return files.get(handle)
}
