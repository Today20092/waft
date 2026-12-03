import { describe, expect, it } from 'vitest'
import { BACKGROUNDS, backgroundFor, hashOf, initialsOf, inkFor } from './faces'

describe('faces', () => {
	it('takes up to two initials, emoji included', () => {
		expect(initialsOf('Ayoub S25 Ultra')).toBe('AS')
		expect(initialsOf('alpha')).toBe('A')
		expect(initialsOf('😀 Bob')).toBe('😀B')
	})

	it('gives a name or id the same colour every time', () => {
		expect(hashOf('device-a')).toBe(hashOf('device-a'))
		expect(hashOf('device-a')).not.toBe(hashOf('device-b'))
	})

	it('writes initials in a colour readable on each background', () => {
		const dark = BACKGROUNDS.find((b) => b.colors[0] === '#1e293b')
		const light = BACKGROUNDS.find((b) => b.colors[0] === '#fde68a')
		expect(dark && inkFor(dark)).toBe('#ffffff')
		expect(light && inkFor(light)).toBe('#1b1f3b')
	})

	it('opens each device on its own light solid, the same every time', () => {
		const seen = new Set(
			['a', 'b', 'c', 'd', 'e', 'f'].map((id) => backgroundFor(id).id)
		)
		expect(seen.size).toBeGreaterThan(1)
		expect(backgroundFor('a')).toBe(backgroundFor('a'))
		for (const id of seen)
			expect(BACKGROUNDS.slice(0, 10).map((b) => b.id)).toContain(id)
	})
})
