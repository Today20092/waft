import { expect, it } from 'vitest'
import { animalFor, animals } from './animals'

it('offers 48 different named WebP pictures the core can store directly', () => {
	expect(new Set(animals.map((a) => a.id)).size).toBe(48)
	expect(new Set(animals.map((a) => a.url)).size).toBe(48)
	for (const { url } of animals) {
		expect(url.startsWith('data:image/webp;base64,')).toBe(true)
		expect(url.length).toBeLessThan(256 * 1024)
	}
})

it('keeps the same fallback for a device across renders', () => {
	expect(animalFor('phone')).toEqual(animalFor('phone'))
	expect(animalFor('phone')).not.toEqual(animalFor('laptop'))
})
