import { describe, expect, it } from 'vitest'
import type { CoreEvent } from '@/core'
import { cueFor } from './EventSounds'

const transfer = (change: object) =>
	({ kind: 'transfer', data: { id: 't', change } }) as CoreEvent
const finished = (kind: string) =>
	transfer({ kind: 'finished', outcome: { kind } })

describe('event cues', () => {
	it('plays a sound for a send, an arrival, a finish and a failure', () => {
		expect(cueFor(transfer({ kind: 'started', direction: 'send' }))).toEqual({
			sound: 'send',
		})
		expect(
			cueFor({ kind: 'incomingOffer', data: { declined: false } } as CoreEvent)
		).toEqual({ sound: 'incoming' })
		expect(cueFor(finished('completed'))).toEqual({ sound: 'done' })
		expect(cueFor(finished('failed'))).toEqual({ sound: 'failed' })
	})

	it('stays quiet for everything else', () => {
		// The offer already played; a receive's start comes just before it.
		expect(
			cueFor(transfer({ kind: 'started', direction: 'receive' }))
		).toBeNull()
		expect(
			cueFor({ kind: 'incomingOffer', data: { declined: true } } as CoreEvent)
		).toBeNull()
		// Per recipient: the transfer's own finish covers it.
		expect(
			cueFor(transfer({ kind: 'recipient', state: { kind: 'done' } }))
		).toBeNull()
		expect(cueFor(finished('cancelled'))).toBeNull()
		expect(cueFor(finished('declined'))).toBeNull()
		expect(cueFor(finished('expired'))).toBeNull()
		expect(cueFor({ kind: 'contacts', data: [] } as CoreEvent)).toBeNull()
	})
})
