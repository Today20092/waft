import { describe, expect, it } from 'vitest'
import type { CoreEvent } from '@/core'
import { moodFor } from './reactions'

const finished = (kind: string) =>
	({
		kind: 'transfer',
		data: { id: 't', change: { kind: 'finished', outcome: { kind } } },
	}) as CoreEvent

describe('face reactions', () => {
	it('ties each mood to what Waft did', () => {
		expect(moodFor({ kind: 'incomingOffer' } as CoreEvent)).toBe('excited')
		expect(moodFor({ kind: 'pairRequest' } as CoreEvent)).toBe('happy')
		expect(moodFor(finished('completed'))).toBe('love')
		expect(moodFor(finished('failed'))).toBe('surprised')
		expect(moodFor(finished('cancelled'))).toBeNull()
		expect(moodFor({ kind: 'contacts', data: [] } as CoreEvent)).toBeNull()
	})
})
