import { act, renderHook, waitFor } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { unwrap, type WaftClient, WaftError } from './client'
import { answer, usePrompts } from './prompts'
import { CoreProvider, useSettings } from './react'
import { applyTransferEvent } from './transfers'
import type { CoreEvent, Settings } from './types'

const settings: Settings = {
	deviceName: '',
	discoverability: 'everyone',
	downloadDir: { kind: 'default' },
	theme: 'system',
	notifications: true,
	autoAcceptFromMyDevices: true,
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
	it('folds a transfer from start to finish', () => {
		let state = applyTransferEvent(
			{},
			{
				id: 't1',
				change: {
					kind: 'started',
					direction: 'send',
					items: [{ name: 'a', size: 10 }],
					recipients: [{ kind: 'contact', id: 'c1' }],
				},
			}
		)
		state = applyTransferEvent(state, {
			id: 't1',
			change: { kind: 'progress', done: 4, total: 10 },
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
			change: { kind: 'route', route: 'direct' },
		})
		state = applyTransferEvent(state, {
			id: 't1',
			change: { kind: 'finished', outcome: { kind: 'completed' } },
		})
		expect(state.t1).toMatchObject({
			done: 4,
			total: 10,
			route: 'direct',
			states: { 'contact:c1': { kind: 'transferring' } },
			outcome: { kind: 'completed' },
		})
	})

	it('ignores events for transfers it never saw start', () => {
		const state = {}
		expect(
			applyTransferEvent(state, {
				id: 'x',
				change: { kind: 'progress', done: 1, total: 2 },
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
				data: { id, name: id, code: '123 456', viaLink: false },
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

	it('reports an answer the core has no command for yet', async () => {
		const { client } = fakeClient()
		await expect(answer(client, 'resolveConflict', 't', true)).rejects.toThrow(
			"ResolveConflict isn't available yet."
		)
	})
})
