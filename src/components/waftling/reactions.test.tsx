import { act, renderHook, waitFor } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'
import {
	type CoreEvent,
	CoreProvider,
	type Questions,
	type WaftClient,
} from '@/core'
import { moodFor, useReactions } from './reactions'

const finished = (kind: string) =>
	({
		kind: 'transfer',
		data: { id: 't', change: { kind: 'finished', outcome: { kind } } },
	}) as CoreEvent

describe('face reactions', () => {
	it('ties each mood to what Waft did', () => {
		expect(
			moodFor({ kind: 'incomingOffer', data: { declined: false } } as CoreEvent)
		).toBe('excited')
		expect(
			moodFor({ kind: 'pairRequest', data: { incoming: true } } as CoreEvent)
		).toBe('happy')
		expect(
			moodFor({ kind: 'pairRequest', data: { incoming: false } } as CoreEvent)
		).toBeNull()
		expect(moodFor(finished('completed'))).toBe('love')
		expect(moodFor(finished('failed'))).toBe('surprised')
		expect(moodFor(finished('cancelled'))).toBeNull()
		expect(moodFor({ kind: 'contacts', data: [] } as CoreEvent)).toBeNull()
	})

	it('holds a reaction while a question covers the face, then plays it', async () => {
		const none: Questions = { offers: [], pairRequests: [], conflicts: [] }
		const listeners = new Set<(e: CoreEvent) => void>()
		const client = {
			questions: vi.fn(async () => none),
			onEvent: (l: (e: CoreEvent) => void) => {
				listeners.add(l)
				return () => listeners.delete(l)
			},
		} as unknown as WaftClient
		const emit = (e: CoreEvent) => {
			for (const l of listeners) l(e)
		}
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => useReactions(true), { wrapper })
		await waitFor(() => expect(client.questions).toHaveBeenCalled())
		const offer = { id: 'o' } as Questions['offers'][number]

		act(() => {
			emit({ kind: 'questions', data: { ...none, offers: [offer] } })
			emit({ kind: 'incomingOffer', data: { declined: false } } as CoreEvent)
		})
		expect(result.current).toBe('none')

		act(() => emit({ kind: 'questions', data: none }))
		expect(result.current).toBe('excited')

		act(() => emit(finished('completed')))
		expect(result.current).toBe('love')
	})
})
