import { act, renderHook, waitFor } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { unwrap, type WaftClient, WaftError } from './client'
import { usePrompts } from './prompts'
import {
	CoreProvider,
	useContacts,
	useHolding,
	useMyDevice,
	useSettings,
} from './react'
import { applyProgress, applySnapshot, clearStalled } from './transfers'
import type { CoreEvent, Questions, Settings, TransferStatus } from './types'

const settings: Settings = {
	deviceName: '',
	discoverability: 'everyone',
	downloadDir: { kind: 'default' },
	theme: 'system',
	accent: 'periwinkle',
	notifications: true,
	notifyAttentionOnly: false,
	notifyPrivate: false,
	sounds: true,
	haptics: true,
	autoAcceptFromMyDevices: true,
	photo: null,
	face: null,
	sameFace: false,
	usageCounts: null,
	holdForMyDevices: false,
	holdTurnedOnBy: null,
	holdForContacts: false,
	holdRightAway: false,
	holdLimitBytes: 10 * 2 ** 30,
	holdKeepDays: 7,
	heldDir: null,
	installUpdatesAutomatically: true,
	wakeByPush: true,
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

const status = (id: string): TransferStatus => ({
	id,
	direction: 'send',
	items: [{ name: 'a', size: 10 }],
	recipients: [
		{ kind: 'contact', id: 'c1' },
		{ kind: 'contact', id: 'c2' },
	],
	done: 0,
	total: 20,
	states: {},
	results: {},
	progress: {},
	routes: {},
	route: null,
	link: null,
	linkExpiresAtMs: null,
	wormholeCode: null,
	outcome: null,
})

describe('transfers', () => {
	it('follows the snapshot and keeps what it measured', () => {
		let state = applySnapshot({}, [status('t1'), status('t2')], 0)
		const c1 = { kind: 'contact', id: 'c1' } as const
		state = applyProgress(
			state,
			{
				id: 't1',
				change: { kind: 'progress', recipient: c1, done: 4, total: 10 },
			},
			1000
		)
		expect(state.t1).toMatchObject({ done: 4, total: 10, bytesPerSecond: 4 })
		// t2 is gone from the core's list; t1 finished. Speed and start survive.
		const finished = { ...status('t1'), done: 4, total: 10 }
		state = applySnapshot(
			state,
			[{ ...finished, outcome: { kind: 'completed' } }],
			2000
		)
		expect(Object.keys(state)).toEqual(['t1'])
		expect(state.t1).toMatchObject({
			outcome: { kind: 'completed' },
			startedAtMs: 0,
			bytesPerSecond: 4,
		})
	})

	it('stops showing a speed once bytes stop for over 3 s', () => {
		let state = applySnapshot({}, [status('t1')], 0)
		state = applyProgress(
			state,
			{
				id: 't1',
				change: {
					kind: 'progress',
					recipient: { kind: 'link' },
					done: 4,
					total: 10,
				},
			},
			1000
		)
		// Still fresh: nothing changes, so nothing re-renders.
		expect(clearStalled(state, 3999)).toBe(state)
		const stalled = clearStalled(state, 4000)
		expect(stalled.t1).toMatchObject({ bytesPerSecond: 0, done: 4 })
		// A finished transfer keeps its last speed.
		const done = { t1: { ...state.t1!, outcome: { kind: 'completed' } } }
		expect(clearStalled(done as typeof state, 9000)).toBe(done)
	})

	it('ignores progress for transfers it has no snapshot of', () => {
		const state = {}
		expect(
			applyProgress(state, {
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

const none: Questions = { offers: [], pairRequests: [], conflicts: [] }

function fakeClient() {
	const listeners = new Set<(e: CoreEvent) => void>()
	const client = {
		getSettings: vi.fn(async () => settings),
		questions: vi.fn(async () => none),
		listContacts: vi.fn(async () => []),
		holding: vi.fn(async () => ({ available: true, items: [], usedBytes: 0 })),
		myDevice: vi.fn(async () => ({ id: 'me', name: 'Desk' })),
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

	it('keeps an event that arrives before the first load answers', async () => {
		const { client, emit } = fakeClient()
		let answer: (s: Settings) => void = () => {}
		vi.mocked(client.getSettings).mockReturnValue(
			new Promise((resolve) => {
				answer = resolve
			})
		)
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => useSettings(), { wrapper })
		act(() => emit({ kind: 'settings', data: { ...settings, theme: 'dark' } }))
		// The load read the old value before the change: it must not undo it.
		await act(async () => answer(settings))
		expect(result.current.data?.theme).toBe('dark')
	})
})

describe('snapshots', () => {
	const wrap =
		(client: WaftClient) =>
		({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
	const all = () => ({
		a: useSettings(),
		b: useSettings(),
		contacts: useContacts(),
		holding: useHolding(),
		device: useMyDevice(),
	})

	it('shares one load per client among every reader, and events reach them all', async () => {
		const { client, emit } = fakeClient()
		const { result } = renderHook(all, { wrapper: wrap(client) })
		await waitFor(() => expect(result.current.device?.name).toBe('Desk'))
		await waitFor(() => expect(result.current.holding).toBeDefined())
		act(() => emit({ kind: 'settings', data: { ...settings, theme: 'dark' } }))
		expect(result.current.a.data?.theme).toBe('dark')
		expect(result.current.b.data?.theme).toBe('dark')
		expect(client.getSettings).toHaveBeenCalledTimes(1)
		expect(client.listContacts).toHaveBeenCalledTimes(1)
		expect(client.myDevice).toHaveBeenCalledTimes(1)
	})

	it('reads at once on a later mount, without asking the core again', async () => {
		const { client } = fakeClient()
		const first = renderHook(() => useSettings(), { wrapper: wrap(client) })
		await waitFor(() => expect(first.result.current.data).toBeDefined())
		first.unmount()
		const later = renderHook(() => useSettings(), { wrapper: wrap(client) })
		expect(later.result.current.data?.theme).toBe('system')
		expect(client.getSettings).toHaveBeenCalledTimes(1)
	})

	it('retries a failed first load when a screen mounts again', async () => {
		const { client } = fakeClient()
		vi.mocked(client.listContacts).mockRejectedValueOnce(new Error('busy'))
		const first = renderHook(() => useContacts(), { wrapper: wrap(client) })
		await waitFor(() => expect(first.result.current.error).toBeDefined())
		first.unmount()
		const later = renderHook(() => useContacts(), { wrapper: wrap(client) })
		await waitFor(() => expect(later.result.current.data).toEqual([]))
		expect(later.result.current.error).toBeUndefined()
		expect(client.listContacts).toHaveBeenCalledTimes(2)
	})

	it('keeps each client to itself', async () => {
		const one = fakeClient()
		const two = fakeClient()
		vi.mocked(two.client.getSettings).mockResolvedValue({
			...settings,
			theme: 'dark',
		})
		const a = renderHook(() => useSettings(), { wrapper: wrap(one.client) })
		const b = renderHook(() => useSettings(), { wrapper: wrap(two.client) })
		await waitFor(() => expect(a.result.current.data?.theme).toBe('system'))
		await waitFor(() => expect(b.result.current.data?.theme).toBe('dark'))
	})

	it('reloads what is held on a held event or a holding setting, not other settings', async () => {
		const { client, emit } = fakeClient()
		const { result } = renderHook(all, { wrapper: wrap(client) })
		await waitFor(() => expect(result.current.a.data).toBeDefined())
		await waitFor(() => expect(client.holding).toHaveBeenCalled())
		const calls = () => vi.mocked(client.holding).mock.calls.length
		const before = calls()
		act(() =>
			emit({
				kind: 'settings',
				data: { ...settings, theme: 'dark', sounds: false },
			})
		)
		expect(calls()).toBe(before)
		act(() =>
			emit({ kind: 'settings', data: { ...settings, holdForContacts: true } })
		)
		expect(calls()).toBe(before + 1)
		act(() => emit({ kind: 'held', data: [] }))
		expect(calls()).toBe(before + 2)
	})
})

describe('usePrompts', () => {
	const pairRequest = (id: string) =>
		({
			id,
			deviceId: 'd',
			name: id,
			photo: null,
			code: '123 456',
			viaLink: false,
			incoming: true,
		}) as const
	const questions = (data: Partial<Questions>): CoreEvent => ({
		kind: 'questions',
		data: { ...none, ...data },
	})
	const setup = (open = none) => {
		const { client, emit } = fakeClient()
		vi.mocked(client.questions).mockResolvedValue(open)
		const respond = vi.fn(async () => null)
		Object.assign(client, { respondToPairRequest: respond })
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		return { emit, respond, result }
	}

	it('loads open questions, so a reload gets them back', async () => {
		const { result } = setup({ ...none, pairRequests: [pairRequest('a')] })
		await waitFor(() => expect(result.current.pair?.id).toBe('a'))
	})

	it('shows the oldest question and answers it', async () => {
		const { emit, respond, result } = setup()
		act(() =>
			emit(questions({ pairRequests: [pairRequest('a'), pairRequest('b')] }))
		)
		expect(result.current.pair?.id).toBe('a')
		await act(() => result.current.respondToPair(true))
		expect(respond).toHaveBeenCalledWith('a', true)
		// Hidden at once, before the core's next snapshot drops it.
		expect(result.current.pair?.id).toBe('b')
		act(() => emit(questions({ pairRequests: [pairRequest('b')] })))
		expect(result.current.pair?.id).toBe('b')
	})

	it('keeps the next request when one is answered twice', async () => {
		const { emit, respond, result } = setup()
		act(() =>
			emit(questions({ pairRequests: [pairRequest('a'), pairRequest('b')] }))
		)
		// A double tap: both answers come from the same render.
		const { respondToPair } = result.current
		await act(async () => {
			await respondToPair(true)
			await respondToPair(true)
		})
		expect(respond).toHaveBeenCalledTimes(1)
		expect(result.current.pair?.id).toBe('b')
	})

	it('puts a question back when answering it fails, so it can be retried', async () => {
		const { client, emit } = fakeClient()
		vi.mocked(client.questions).mockResolvedValue(none)
		const accept = vi.fn(async () => {
			throw new Error('That folder cannot be written')
		})
		const decline = vi.fn(async () => {
			throw new Error('offer not found')
		})
		Object.assign(client, { acceptOfferInto: accept, respondToOffer: decline })
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		const offer = {
			id: 't1',
			from: 'c1',
			items: [],
			sender: null,
			insteadOf: null,
			dropFolder: null,
			declined: false,
		}
		act(() => emit(questions({ offers: [offer] })))
		await act(() =>
			expect(result.current.acceptOfferInto('C:/locked')).rejects.toThrow()
		)
		expect(result.current.offer?.id).toBe('t1')
		// A failed decline isn't left showing as declined.
		await act(() =>
			expect(result.current.respondToOffer(false)).rejects.toThrow()
		)
		expect(result.current.offer?.declined).toBe(false)
		// And it can be answered again.
		await act(() =>
			expect(result.current.acceptOfferInto('C:/locked')).rejects.toThrow()
		)
		expect(accept).toHaveBeenCalledTimes(2)
	})

	it('holds a decline for Undo, then a second no tells the sender', async () => {
		const { client, emit } = fakeClient()
		vi.mocked(client.questions).mockResolvedValue(none)
		const respond = vi.fn(async () => null)
		const undo = vi.fn(async () => null)
		Object.assign(client, { respondToOffer: respond, undoDecline: undo })
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		const offer = {
			id: 't1',
			from: 'c1',
			items: [],
			sender: null,
			insteadOf: null,
			dropFolder: null,
			declined: false,
		}
		act(() => emit(questions({ offers: [offer] })))
		// A double tap on Decline: held once, shown declined before the core says so.
		const { respondToOffer } = result.current
		await act(async () => {
			await respondToOffer(false)
			await respondToOffer(false)
		})
		expect(respond).toHaveBeenCalledTimes(1)
		expect(result.current.offer?.declined).toBe(true)
		act(() => emit(questions({ offers: [{ ...offer, declined: true }] })))
		await act(() => result.current.undoDecline())
		expect(undo).toHaveBeenCalledWith('t1')
		// Back before the core's echo, and still declined-able.
		expect(result.current.offer?.declined).toBe(false)
		await act(() => result.current.respondToOffer(false))
		await act(() => result.current.respondToOffer(false))
		expect(respond).toHaveBeenCalledTimes(3)
		expect(result.current.offer).toBeUndefined()
	})

	it('shows an Undo or decline made elsewhere, once the core echoed this one', async () => {
		const { client, emit } = fakeClient()
		vi.mocked(client.questions).mockResolvedValue(none)
		Object.assign(client, { respondToOffer: vi.fn(async () => null) })
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(), { wrapper })
		const offer = {
			id: 't1',
			from: 'c1',
			items: [],
			sender: null,
			insteadOf: null,
			dropFolder: null,
			declined: false,
		}
		act(() => emit(questions({ offers: [offer] })))
		await act(() => result.current.respondToOffer(false))
		act(() => emit(questions({ offers: [{ ...offer, declined: true }] })))
		// Undo from the system notification: the core says it's open again.
		act(() => emit(questions({ offers: [offer] })))
		expect(result.current.offer?.declined).toBe(false)
		// And a decline from there shows here too.
		act(() => emit(questions({ offers: [{ ...offer, declined: true }] })))
		expect(result.current.offer?.declined).toBe(true)
	})

	it('closes whatever the core closed', () => {
		const { emit, result } = setup()
		act(() =>
			emit(
				questions({
					pairRequests: [pairRequest('a')],
					offers: [
						{
							id: 't1',
							from: 'c1',
							items: [],
							sender: null,
							insteadOf: null,
							dropFolder: null,
							declined: false,
						},
					],
					conflicts: [{ transfer: 't2', names: ['a.txt'] }],
				})
			)
		)
		expect(result.current.pair?.id).toBe('a')
		expect(result.current.offer?.id).toBe('t1')
		expect(result.current.conflict?.transfer).toBe('t2')
		act(() => emit(questions({})))
		expect(result.current.pair).toBeUndefined()
		expect(result.current.offer).toBeUndefined()
		expect(result.current.conflict).toBeUndefined()
	})
})
