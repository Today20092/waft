import { act, renderHook, waitFor } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { unwrap, type WaftClient, WaftError } from './client'
import { usePrompts } from './prompts'
import { CoreProvider, useSettings } from './react'
import { applyTransferEvent, KEEP_FINISHED } from './transfers'
import type { CoreEvent, Settings } from './types'

const settings: Settings = {
	deviceName: '',
	discoverability: 'everyone',
	downloadDir: { kind: 'default' },
	theme: 'system',
	accent: 'periwinkle',
	notifications: true,
	autoAcceptFromMyDevices: true,
	photo: null,
	usageCounts: null,
}

describe('unwrap', () => {
	it('returns data and throws typed errors', () => {
		expect(unwrap({ status: 'ok', data: 5 })).toBe(5)
		expect(unwrap([1])).toEqual([1])
		const failing = () =>
			unwrap({
				status: 'error',
				error: { kind: 'unimplemented', feature: 'sending' },
			})
		expect(failing).toThrow(WaftError)
		expect(failing).toThrow("Sending isn't available yet.")
	})
})

describe('applyTransferEvent', () => {
	it('keeps only the newest finished transfers', () => {
		let state = {}
		for (let i = 0; i <= KEEP_FINISHED; i++) {
			const id = `t${i}`
			state = applyTransferEvent(state, {
				id,
				change: {
					kind: 'started',
					direction: 'send',
					items: [],
					recipients: [],
				},
			})
			state = applyTransferEvent(state, {
				id,
				change: { kind: 'finished', outcome: { kind: 'completed' } },
			})
		}
		expect(Object.keys(state)).toHaveLength(KEEP_FINISHED)
		expect(state).not.toHaveProperty('t0')
	})

	it('folds a transfer from start to finish', () => {
		let state = applyTransferEvent(
			{},
			{
				id: 't1',
				change: {
					kind: 'started',
					direction: 'send',
					items: [{ name: 'a', size: 10 }],
					recipients: [
						{ kind: 'contact', id: 'c1' },
						{ kind: 'contact', id: 'c2' },
					],
				},
			}
		)
		const c1 = { kind: 'contact', id: 'c1' } as const
		const c2 = { kind: 'contact', id: 'c2' } as const
		state = applyTransferEvent(state, {
			id: 't1',
			change: { kind: 'progress', recipient: c1, done: 4, total: 10 },
		})
		state = applyTransferEvent(state, {
			id: 't1',
			change: { kind: 'progress', recipient: c2, done: 6, total: 10 },
		})
		state = applyTransferEvent(state, {
			id: 't1',
			change: {
				kind: 'recipient',
				recipient: { kind: 'contact', id: 'c1' },
				state: { kind: 'transferring' },
			},
		})
		state = applyTransferEvent(state, {
			id: 't1',
			change: { kind: 'route', recipient: c2, route: 'direct' },
		})
		state = applyTransferEvent(state, {
			id: 't1',
			change: { kind: 'finished', outcome: { kind: 'completed' } },
		})
		expect(state.t1).toMatchObject({
			done: 10,
			total: 20,
			route: 'direct',
			routes: { 'contact:c2': 'direct' },
			states: { 'contact:c1': { kind: 'transferring' } },
			outcome: { kind: 'completed' },
		})
	})

	it('ignores events for transfers it never saw start', () => {
		const state = {}
		expect(
			applyTransferEvent(state, {
				id: 'x',
				change: {
					kind: 'progress',
					recipient: { kind: 'link' },
					done: 1,
					total: 2,
				},
			})
		).toBe(state)
	})
})

function fakeClient() {
	const listeners = new Set<(e: CoreEvent) => void>()
	const client = {
		getSettings: vi.fn(async () => settings),
		onEvent: (listener: (e: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
	} as unknown as WaftClient
	const emit = (event: CoreEvent) => {
		for (const l of listeners) l(event)
	}
	return { client, emit }
}

describe('useSettings', () => {
	it('loads once, then follows settings events', async () => {
		const { client, emit } = fakeClient()
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => useSettings(), { wrapper })
		await waitFor(() => expect(result.current.data?.theme).toBe('system'))
		act(() => emit({ kind: 'settings', data: { ...settings, theme: 'dark' } }))
		expect(result.current.data?.theme).toBe('dark')
		expect(client.getSettings).toHaveBeenCalledTimes(1)
	})
})

describe('usePrompts', () => {
	it('queues pair requests and answers the oldest', async () => {
		const { client, emit } = fakeClient()
		const respond = vi.fn(async () => null)
		Object.assign(client, { respondToPairRequest: respond })
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		const request = (id: string) =>
			({
				kind: 'pairRequest',
				data: { id, name: id, code: '123 456', viaLink: false, incoming: true },
			}) as unknown as CoreEvent
		act(() => {
			emit(request('a'))
			emit(request('b'))
		})
		expect(result.current.pair?.id).toBe('a')
		await act(() => result.current.respondToPair(true))
		expect(respond).toHaveBeenCalledWith('a', true)
		expect(result.current.pair?.id).toBe('b')
	})

	it('keeps the next request when one is answered twice', async () => {
		const { client, emit } = fakeClient()
		Object.assign(client, { respondToPairRequest: vi.fn(async () => null) })
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		act(() => {
			for (const id of ['a', 'b'])
				emit({ kind: 'pairRequest', data: { id } } as unknown as CoreEvent)
		})
		// A double tap: both answers come from the same render.
		const { respondToPair } = result.current
		await act(async () => {
			await respondToPair(true)
			await respondToPair(true)
		})
		expect(result.current.pair?.id).toBe('b')
	})

	it('closes a pair request the core withdrew', () => {
		const { client, emit } = fakeClient()
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		act(() =>
			emit({
				kind: 'pairRequest',
				data: {
					id: 'a',
					deviceId: 'd',
					name: 'A',
					photo: null,
					code: '1234567',
					viaLink: false,
					incoming: true,
				},
			})
		)
		expect(result.current.pair?.id).toBe('a')
		act(() => emit({ kind: 'pairRequestClosed', data: 'a' }))
		expect(result.current.pair).toBeUndefined()
	})

	it('closes an offer and a conflict when their transfer ends', () => {
		const { client, emit } = fakeClient()
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		act(() => {
			emit({
				kind: 'incomingOffer',
				data: { id: 't1', from: 'c1', items: [], sender: null },
			} as unknown as CoreEvent)
			emit({
				kind: 'receiveConflict',
				data: { transfer: 't2', names: ['a.txt'] },
			})
		})
		expect(result.current.offer?.id).toBe('t1')
		expect(result.current.conflict?.transfer).toBe('t2')
		const finished = (id: string): CoreEvent => ({
			kind: 'transfer',
			data: {
				id,
				change: { kind: 'finished', outcome: { kind: 'cancelled' } },
			},
		})
		act(() => {
			emit(finished('t1'))
			emit(finished('t2'))
		})
		expect(result.current.offer).toBeUndefined()
		expect(result.current.conflict).toBeUndefined()
	})
})
