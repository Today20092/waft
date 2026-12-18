// The core accepts WebP data URLs. Save the same bytes that the picker displays.
const pictures = import.meta.glob<string>('../assets/waftlings/*.webp', {
	eager: true,
	import: 'default',
	query: '?inline',
})
export const animals = Object.entries(pictures).map(([path, url]) => ({
	id: path.slice(path.lastIndexOf('/') + 1, -'.webp'.length),
	url,
}))

export function hashOf(text: string): number {
	let h = 0x811c9dc5
	for (const c of text) h = Math.imul(h ^ c.codePointAt(0)!, 0x01000193)
	return h >>> 0
}

const animalPictures = new Set(animals.map(({ url }) => url))

export function isAnimal(url: string) {
	return animalPictures.has(url)
}

// A local fallback for unpaired peers. Never send the picture to identify them.
export function animalFor(seed: string) {
	return animals[hashOf(seed) % animals.length]
}
