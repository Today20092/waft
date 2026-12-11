import { describe, expect, it } from 'vitest'
import type { Contact } from '@/core'
import { t } from '@/i18n'
import { handHint, namesOf } from './HandToHolder'

describe('hand-over hint', () => {
	it('names up to three people, then counts the rest', () => {
		expect(namesOf(['Omar'], t)).toBe('Omar')
		expect(namesOf(['Omar', 'Sara'], t)).toBe('Omar and Sara')
		expect(namesOf(['Omar', 'Sara', 'Mum'], t)).toBe('Omar, Sara, and Mum')
		expect(namesOf(['Omar', 'Sara', 'Mum', 'Ali'], t)).toBe(
			'Omar, Sara, and 2 more'
		)
	})

	it('says "it" for one person and "they" for several', () => {
		const pc = { name: 'Office PC' } as Contact
		expect(handHint(pc, ['Omar'], t)).toBe(
			'You can close Waft. Office PC delivers it when Omar’s online.'
		)
		expect(handHint(pc, ['Omar', 'Sara'], t)).toBe(
			'You can close Waft. Office PC delivers to Omar and Sara when they’re online.'
		)
	})
})
