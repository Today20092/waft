import { hashOf } from './faceSeed'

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

// A local fallback for unpaired peers. Never send the picture to identify them.
export function animalFor(seed: string) {
	return animals[hashOf(seed) % animals.length]
}
