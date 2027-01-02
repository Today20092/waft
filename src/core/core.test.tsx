import { act, renderHook, waitFor } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { unwrap, type WaftClient, WaftError } from './client'
import { usePermissions } from './permissions'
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
	deviceColors: false,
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
	appsMaySend: false,
	bluetoothNearby: false,
	relays: [],
	relaysAtMs: 0,
	askedSetup: false,
	askedOpenAtLogin: false,
	askedToHold: false,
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
	cancelling: false,
	outcome: null,
})

/** `t1` after its one recipient's progress, as [when, done] of 1000. */
const moving = (...events: (readonly [number, number])[]) =>
	events.reduce(
		(state, [at, done]) =>
			applyProgress(
				state,
				{
					id: 't1',
					change: {
						kind: 'progress',
						recipient: { kind: 'contact', id: 'c1' },
						done,
						total: 1000,
					},
				},
				at
			),
		applySnapshot({}, [status('t1')], 0)
	)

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
		// One sample says where it is, not how fast it goes.
		expect(state.t1).toMatchObject({ done: 4, total: 10, bytesPerSecond: 0 })
		state = applyProgress(
			state,
			{
				id: 't1',
				change: { kind: 'progress', recipient: c1, done: 8, total: 10 },
			},
			2000
		)
		expect(state.t1).toMatchObject({ done: 8, bytesPerSecond: 4 })
		// t2 is gone from the core's list; t1 finished. Speed and start survive.
		const finished = { ...status('t1'), done: 8, total: 10 }
		state = applySnapshot(
			state,
			[{ ...finished, outcome: { kind: 'completed' } }],
			2500
		)
		expect(Object.keys(state)).toEqual(['t1'])
		expect(state.t1).toMatchObject({
			outcome: { kind: 'completed' },
			startedAtMs: 0,
			bytesPerSecond: 4,
		})
	})

	it('stops showing a speed once bytes stop for over 3 s', () => {
		const state = moving([0, 0], [1000, 4])
		// Still fresh: nothing changes, so nothing re-renders.
		expect(clearStalled(state, 3999)).toBe(state)
		const stalled = clearStalled(state, 4000)
		expect(stalled.t1).toMatchObject({ bytesPerSecond: 0, done: 4 })
		// A finished transfer keeps its last speed.
		const done = { t1: { ...state.t1!, outcome: { kind: 'completed' } } }
		expect(clearStalled(done as typeof state, 9000)).toBe(done)
	})

	it.each([
		['a speed that holds', [0, 0], [500, 5], [1000, 10], 10],
		[
			'a speed that changes, as its average',
			[0, 0],
			[1000, 30],
			[2000, 40],
			20,
		],
		[
			'nothing after less than a second, as for a tiny file',
			[0, 0],
			[300, 50],
			[900, 100],
			0,
		],
		[
			'no negative speed when it starts over',
			[0, 50],
			[1000, 80],
			[1200, 5],
			0,
		],
	] as const)('measures %s', (_, a, b, c, speed) => {
		expect(moving(a, b, c).t1?.bytesPerSecond).toBe(speed)
	})

	it('goes by the last 5 seconds, so an old speed does not linger', () => {
		// 100 B/s for five seconds, then 10 B/s for five more.
		const fast = [0, 1, 2, 3, 4, 5].map((s) => [s * 1000, s * 100] as const)
		const slow = [6, 7, 8, 9, 10].map(
			(s) => [s * 1000, 500 + (s - 5) * 10] as const
		)
		expect(moving(...fast).t1?.bytesPerSecond).toBe(100)
		expect(moving(...fast, ...slow).t1?.bytesPerSecond).toBe(10)
	})

	it('does not count bytes a resume already had, or a stall, as speed', () => {
		// Resumed at 900: the first sample is where it starts, not its speed.
		expect(moving([0, 900], [1000, 910]).t1?.bytesPerSecond).toBe(10)
		// Cut off for 10 s and back with 800 more kept: measured afresh.
		const back = moving([0, 0], [1000, 10], [11_000, 810])
		expect(back.t1?.bytesPerSecond).toBe(0)
		expect(
			moving([0, 0], [1000, 10], [11_000, 810], [12_000, 820]).t1
				?.bytesPerSecond
		).toBe(10)
	})

	it('starts over when a second recipient accepts', () => {
		const state = moving([0, 0], [1000, 10])
		const joined = applyProgress(
			state,
			{
				id: 't1',
				change: {
					kind: 'progress',
					recipient: { kind: 'contact', id: 'c2' },
					done: 700,
					total: 1000,
				},
			},
			1200
		)
		expect(joined.t1).toMatchObject({ done: 710, bytesPerSecond: 0 })
	})

	it('keeps progress and speed when only the route changes', () => {
		const before = moving([0, 0], [1000, 10])
		const { startedAtMs, bytesPerSecond, samples, ...core } = before.t1!
		const after = applySnapshot(before, [{ ...core, route: 'direct' }], 1500)
		expect(after.t1).toEqual({ ...before.t1, route: 'direct' })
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

it('keeps a later notification grant when an old refusal arrives last', async () => {
	const { client } = fakeClient()
	let refuse!: () => void
	const blocked = {
		notifications: 'blocked',
		localNetwork: null,
		pushWake: true,
	} as const
	const granted = { ...blocked, notifications: 'granted' } as const
	Object.assign(client, {
		permissions: vi
			.fn()
			.mockResolvedValueOnce(blocked)
			.mockResolvedValue(granted),
		askPermission: () =>
			new Promise((resolve) => {
				refuse = () => resolve(blocked)
			}),
	})
	const wrapper = ({ children }: { children: ReactNode }) => (
		<CoreProvider client={client}>{children}</CoreProvider>
	)
	const { result, unmount } = renderHook(usePermissions, { wrapper })
	await waitFor(() => expect(result.current.permissions).toEqual(blocked))
	const asking = result.current.ask('notifications')
	await act(async () => {
		document.dispatchEvent(new Event('visibilitychange'))
	})
	expect(result.current.permissions).toEqual(granted)
	await act(async () => {
		refuse()
		await asking
	})
	expect(result.current.permissions).toEqual(granted)
	unmount()
})

it('checks permissions again when the window gets the focus back', async () => {
	const { client } = fakeClient()
	const allowed = {
		notifications: 'granted',
		localNetwork: null,
		pushWake: false,
	} as const
	const blocked = { ...allowed, notifications: 'blocked' } as const
	Object.assign(client, {
		permissions: vi
			.fn()
			.mockResolvedValueOnce(allowed)
			.mockResolvedValue(blocked),
	})
	const wrapper = ({ children }: { children: ReactNode }) => (
		<CoreProvider client={client}>{children}</CoreProvider>
	)
	const { result, unmount } = renderHook(usePermissions, { wrapper })
	await waitFor(() => expect(result.current.permissions).toEqual(allowed))
	await act(async () => {
		window.dispatchEvent(new Event('focus'))
	})
	expect(result.current.permissions).toEqual(blocked)
	unmount()
})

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
	const setup = (open = none, preferred?: string) => {
		const { client, emit } = fakeClient()
		vi.mocked(client.questions).mockResolvedValue(open)
		const respond = vi.fn(async () => null)
		Object.assign(client, { respondToPairRequest: respond })
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result } = renderHook(() => usePrompts(preferred), { wrapper })
		return { emit, respond, result }
	}

	it('loads open questions, so a reload gets them back', async () => {
		const { result } = setup({ ...none, pairRequests: [pairRequest('a')] })
		await waitFor(() => expect(result.current.pair?.id).toBe('a'))
	})

	it('opens the tapped question, then goes back to the oldest one', async () => {
		const { emit, respond, result } = setup(none, 'pair:b')
		act(() =>
			emit(questions({ pairRequests: [pairRequest('a'), pairRequest('b')] }))
		)
		expect(result.current.pair?.id).toBe('b')
		expect(respond).not.toHaveBeenCalled()
		await act(() => result.current.respondToPair(true))
		expect(respond).toHaveBeenCalledWith('b', true)
		expect(result.current.pair?.id).toBe('a')
	})

	it('puts an offer off until it is chosen again', () => {
		const { client, emit } = fakeClient()
		vi.mocked(client.questions).mockResolvedValue(none)
		const wrapper = ({ children }: { children: ReactNode }) => (
			<CoreProvider client={client}>{children}</CoreProvider>
		)
		const { result, rerender } = renderHook(
			(at: { prompt?: string; visit?: string }) =>
				usePrompts(at.prompt, at.visit),
			{ wrapper, initialProps: { prompt: 'offer:a', visit: '1' } }
		)
		const offer = (id: string) => ({
			id,
			from: 'c1',
			items: [],
			sender: null,
			insteadOf: null,
			dropFolder: null,
			declined: false,
		})
		act(() => emit(questions({ offers: [offer('a'), offer('b')] })))
		expect([result.current.offer?.id, result.current.more]).toEqual(['a', 1])
		act(() => result.current.putOff())
		expect([result.current.offer?.id, result.current.more]).toEqual(['b', 0])
		act(() => result.current.putOff())
		expect(result.current.offer).toBeUndefined()
		// The same place again doesn't nag; choosing it does ask.
		rerender({ prompt: 'offer:a', visit: '1' })
		expect(result.current.offer).toBeUndefined()
		rerender({ prompt: 'offer:a', visit: '2' })
		expect(result.current.offer?.id).toBe('a')
	})

	it('keeps Undo for the chosen offer ahead of other questions', () => {
		const { emit, result } = setup(none, 'offer:b')
		const offer = (id: string) => ({
			id,
			from: 'c1',
			items: [],
			sender: null,
			insteadOf: null,
			dropFolder: null,
			declined: id === 'b',
		})
		const pending = {
			pairRequests: [pairRequest('p')],
			conflicts: [{ transfer: 't', names: ['file'] }],
		}
		act(() => emit(questions({ ...pending, offers: [offer('a'), offer('b')] })))
		expect(result.current.offer?.id).toBe('b')
		expect(result.current.offer?.declined).toBe(true)
		expect(result.current.conflict).toBeUndefined()
		expect(result.current.pair).toBeUndefined()
		act(() => emit(questions({ ...pending, offers: [offer('a')] })))
		expect(result.current.conflict?.transfer).toBe('t')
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
