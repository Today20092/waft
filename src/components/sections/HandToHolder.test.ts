import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import type { Contact } from '@/core'
import { t } from '@/i18n'
import {
	FILES_GONE,
	handHint,
	handOverStatus,
	heldStatus,
	namesOf,
} from './HandToHolder'

const desk = { id: 'desk', kind: 'myDevice' } as Contact
const held = (copies: { holder: string; holderName: string }[] = []) =>
	({
		kind: 'held',
		holder: 'desk',
		holderName: 'Desktop',
		root: 'r',
		copies,
	}) as const

describe('a send held on my own desktop (ADR 0013)', () => {
	it('names both holders when a second copy is kept', () => {
		const state = held([{ holder: 'laptop', holderName: 'Laptop' }])
		expect(handOverStatus({ state, note: null }, [desk], t)).toBe(
			'Held on Desktop and Laptop · you can close Waft'
		)
	})

	it('says what the core noted: unreachable here, or still waking them', () => {
		for (const note of [
			'Couldn’t reach Sara from this device, so Desktop is delivering it',
			'Held on Desktop · Desktop keeps waking Sara',
		])
			expect(handOverStatus({ state: held(), note }, [desk], t)).toBe(note)
	})

	it('names a contact’s holder with who it waits for', () => {
		const state = held([{ holder: 'b', holderName: 'Sam’s PC' }])
		expect(handOverStatus({ state, note: null }, [], t)).toBeUndefined()
		expect(heldStatus({ state, note: null }, 'Sara', [], t)).toBe(
			'Held on Desktop and Sam’s PC: delivers when Sara is online'
		)
	})

	it('shows how far a copy to the desktop got', () => {
		const state = {
			kind: 'copying',
			holder: 'desk',
			holderName: 'Desktop',
			done: 40,
			total: 100,
		} as const
		expect(handOverStatus({ state, note: null }, [desk], t)).toBe(
			'Copying to Desktop… 40%'
		)
	})
})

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

it('matches the core’s files-gone note word for word', () => {
	const core = readFileSync('crates/waft-core/src/outbox.rs', 'utf8')
	expect(core).toContain(`FILES_GONE: &str = "${FILES_GONE}"`)
})
