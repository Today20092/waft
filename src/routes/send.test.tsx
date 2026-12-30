import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	within,
} from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SenderProvider } from '@/components/sender/SenderProvider'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type {
	CoreEvent,
	Delivery,
	HistoryEntry,
	Route,
	TransferStatus,
} from '@/core/types'
import { t } from '@/i18n'
import { withActivity } from '@/lib/activity-fixture'
import { waitingStatus } from '@/lib/send-lifecycle'
import { SendPage } from './send'

// The installed app; a browser always goes through the relay.
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
}))

// Window drag-and-drop needs a real webview.
vi.mock('@/components/sections/OpenAtLoginCard', () => ({
	OpenAtLoginCard: () => null,
}))
vi.mock('@/hooks/useFileDrop', () => ({ useFileDrop: () => false }))

const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
const button = (name: string) => screen.queryByRole('button', { name })
/** A row's words: the heading often says the same of the whole send. */
const text = (words: RegExp) =>
	screen.queryByText(words, { ignore: 'h1, script, style' })

/** The stops of the route Sam's row draws, each as its name and note (#846). */
const stops = () =>
	within(screen.getByRole('list', { name: 'Sam' }))
		.getAllByRole('listitem')
		.map((stop) => stop.textContent)

const sam = { kind: 'contact', id: 'sam' } as const
const ana = { kind: 'contact', id: 'ana' } as const

/** What the core says Sam got. */
const got = (delivery: Delivery) => ({
	'contact:sam': { delivery, items: null },
})

async function openSend(shell: Partial<WaftClient>) {
	const listeners = new Set<(event: CoreEvent) => void>()
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		onExternalItems: () => () => {},
		listTransfers: async () => [],
		takeExternalItems: async () => [
			{
				items: [
					{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
				],
				to: null,
			},
		],
		listContacts: async () => [
			{
				id: 'sam',
				name: 'Sam',
				kind: 'person',
				blocked: false,
				pairedAtMs: 0,
				online: true,
			},
		],
		listNearby: async () => [],
		listOutbox: async () => [],
		listHistory: async () => [],
		send: async () => ({ transfer: 't1', queued: [] }),
		firewallBlocksWaft: async () => 'no' as const,
		...shell,
	} as unknown as WaftClient
	render(
		<MemoryRouter>
			<CoreProvider client={withActivity(client)}>
				<TransfersProvider>
					<SenderProvider>
						<SendPage />
					</SenderProvider>
				</TransfersProvider>
			</CoreProvider>
		</MemoryRouter>
	)
	await wait(0)
	fireEvent.click(screen.getByRole('button', { name: /Sam/ }))
	return listeners
}

async function sending(shell: Partial<WaftClient> = {}, also: string[] = []) {
	const listeners = await openSend(shell)
	for (const name of also)
		fireEvent.click(screen.getByRole('button', { name: new RegExp(name) }))
	;(shell as { onPick?: () => void }).onPick?.()
	fireEvent.click(screen.getByRole('button', { name: /^Send to / }))
	await wait(0)
	// The core's snapshot of the one transfer, sent whole after each change.
	let status: TransferStatus = {
		id: 't1',
		direction: 'send',
		items: [{ name: 'a.txt', size: 1 }],
		recipients: [sam],
		done: 0,
		total: 1,
		states: { 'contact:sam': { kind: 'transferring' } },
		results: {},
		progress: {},
		routes: {},
		route: null,
		link: null,
		linkExpiresAtMs: null,
		wormholeCode: null,
		cancelling: false,
		outcome: null,
	}
	const publish = (change: Partial<TransferStatus>) =>
		act(() => {
			status = { ...status, ...change }
			for (const listener of listeners)
				listener({ kind: 'transfers', data: [status] })
		})
	publish({})
	return {
		publish,
		route: (route: Route) =>
			publish({ route, routes: { 'contact:sam': route } }),
		finish: () =>
			publish({
				results: got('delivered'),
				outcome: { kind: 'completed' },
			}),
		progress: (done: number, total: number) =>
			publish({ done, total, progress: { 'contact:sam': { done, total } } }),
		deliver: () =>
			publish({
				states: { 'contact:sam': { kind: 'done' } },
				results: got('delivered'),
				outcome: { kind: 'completed' },
			}),
		/** Any other core event, such as the Outbox changing. */
		emit: (event: CoreEvent) =>
			act(() => {
				for (const listener of listeners) listener(event)
			}),
	}
}

describe('picking a recipient before the files', () => {
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	async function countdown() {
		vi.useFakeTimers()
		const send = vi.fn(async () => ({
			transfer: 't1',
			queued: [],
			missing: [],
		}))
		await openSend({
			takeExternalItems: async () => [],
			pickFiles: async () => [
				{
					name: 'b.txt',
					size: 1,
					files: null,
					source: { kind: 'path', path: 'b.txt' },
				},
			],
			send,
		})
		fireEvent.click(screen.getByRole('button', { name: 'Files' }))
		await wait(0)
		expect(screen.getByText('in 5s')).toBeTruthy()
		return send
	}

	it('sends once even when Send now is tapped in the last second', async () => {
		const send = await countdown()
		for (let i = 0; i < 4; i++) await wait(1000)
		expect(screen.getByText('in 1s')).toBeTruthy()
		fireEvent.click(screen.getByRole('button', { name: 'Send now' }))
		await wait(0)
		expect(send).toHaveBeenCalledTimes(1)
		await wait(5000)
		expect(send).toHaveBeenCalledTimes(1)
	})

	it('sends automatically after five seconds', async () => {
		const send = await countdown()
		for (let i = 0; i < 4; i++) await wait(1000)
		expect(send).not.toHaveBeenCalled()
		await wait(1000)
		expect(send).toHaveBeenCalledTimes(1)
	})

	it('keeps the files and recipient on Undo', async () => {
		const send = await countdown()
		fireEvent.click(screen.getByRole('button', { name: 'Undo' }))
		await wait(6000)
		expect(send).not.toHaveBeenCalled()
		expect(screen.getByText('b.txt')).toBeTruthy()
		expect(button('Send to Sam')).toBeTruthy()
	})
})

describe('a send that stays on the relay', () => {
	beforeEach(() => {
		vi.useFakeTimers()
	})
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	it('shows a hint after 5 seconds', async () => {
		const send = await sending()
		send.route('relay')
		await wait(4_000)
		expect(text(/through a relay, so it's slower/)).toBeNull()

		await wait(1_000)
		expect(text(/through a relay, so it's slower/)).not.toBeNull()
		expect(button('Fix')).toBeNull()
	})

	it('says nothing when the route turns direct in time', async () => {
		const send = await sending()
		send.route('relay')
		await wait(4_000)
		send.route('local')
		await wait(10_000)
		expect(text(/relay, so it's slower/)).toBeNull()
	})

	it('drops the hint once the route leaves the relay or the send ends', async () => {
		const send = await sending()
		send.route('relay')
		await wait(5_000)
		send.route('direct')
		expect(text(/relay, so it's slower/)).toBeNull()

		send.route('relay')
		await wait(5_000)
		send.finish()
		expect(text(/relay, so it's slower/)).toBeNull()
	})

	it('offers a fix when the firewall blocks Waft', async () => {
		let blocked: 'no' | 'fixable' = 'fixable'
		const allowThroughFirewall = vi.fn(async () => {
			blocked = 'no'
			return null
		})
		const openFirewallSettings = vi.fn(async () => null)
		const send = await sending({
			firewallBlocksWaft: async () => blocked,
			allowThroughFirewall,
			openFirewallSettings,
		})
		send.route('relay')
		await wait(5_000)
		expect(text(/Windows Firewall may be blocking Waft/)).not.toBeNull()

		fireEvent.click(screen.getByRole('button', { name: 'Firewall settings' }))
		expect(openFirewallSettings).toHaveBeenCalledOnce()

		fireEvent.click(screen.getByRole('button', { name: 'Fix' }))
		await wait(0)
		expect(allowThroughFirewall).toHaveBeenCalledOnce()
		expect(text(/Waft is allowed on your private network/)).not.toBeNull()
		expect(button('Fix')).toBeNull()
	})

	it.each([
		['Windows says no', async () => Promise.reject(new Error('cancelled'))],
		['the rule changes nothing', async () => null],
	])('keeps the fix on offer when %s', async (_, allowThroughFirewall) => {
		const send = await sending({
			firewallBlocksWaft: async () => 'fixable' as const,
			allowThroughFirewall,
		})
		send.route('relay')
		await wait(5_000)
		fireEvent.click(screen.getByRole('button', { name: 'Fix' }))
		await wait(0)
		expect(text(/still blocked/)).not.toBeNull()
		expect(button('Fix')).not.toBeNull()
		expect(button('Firewall settings')).not.toBeNull()
	})

	it('offers no fix when only a public network blocks Waft', async () => {
		const send = await sending({
			firewallBlocksWaft: async () => 'publicOnly' as const,
		})
		send.route('relay')
		await wait(5_000)
		expect(text(/blocks Waft on public networks/)).not.toBeNull()
		expect(button('Fix')).toBeNull()
		expect(button('Firewall settings')).not.toBeNull()
	})

	it('says so when the fix leaves only a public network blocked', async () => {
		let blocked: 'fixable' | 'publicOnly' = 'fixable'
		const send = await sending({
			firewallBlocksWaft: async () => blocked,
			allowThroughFirewall: async () => {
				blocked = 'publicOnly'
				return null
			},
		})
		send.route('relay')
		await wait(5_000)
		fireEvent.click(screen.getByRole('button', { name: 'Fix' }))
		await wait(0)
		expect(text(/blocks Waft on public networks/)).not.toBeNull()
		expect(text(/still blocked/)).toBeNull()
		expect(button('Fix')).toBeNull()
	})

	it('waits for Windows without asking twice or dropping focus', async () => {
		const allowThroughFirewall = vi.fn(() => new Promise<null>(() => {}))
		const send = await sending({
			firewallBlocksWaft: async () => 'fixable' as const,
			allowThroughFirewall,
		})
		send.route('relay')
		await wait(5_000)
		const fix = screen.getByRole('button', { name: 'Fix' })
		fireEvent.click(fix)
		const waiting = screen.getByRole('button', {
			name: 'Waiting for Windows…',
		})
		fireEvent.click(waiting)
		expect(allowThroughFirewall).toHaveBeenCalledOnce()
		// A disabled button loses keyboard focus; this one only says it's busy.
		expect(waiting.hasAttribute('disabled')).toBe(false)
		expect(waiting.getAttribute('aria-disabled')).toBe('true')
	})
})

describe('a share aimed at one of my devices (Direct Share)', () => {
	afterEach(cleanup)

	it('sends at once, with no picking', async () => {
		const send = vi.fn(async () => ({ transfer: 't1', queued: [] }))
		const client = {
			onEvent: () => () => {},
			onExternalItems: () => () => {},
			listTransfers: async () => [],
			takeExternalItems: async () => [
				{
					items: [
						{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
					],
					to: 'sam',
				},
			],
			listContacts: async () => [],
			listNearby: async () => [],
			listOutbox: async () => [],
			listHistory: async () => [],
			send,
			firewallBlocksWaft: async () => 'no' as const,
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={withActivity(client)}>
					<TransfersProvider>
						<SenderProvider>
							<SendPage />
						</SenderProvider>
					</TransfersProvider>
				</CoreProvider>
			</MemoryRouter>
		)
		await act(async () => {})
		expect(send).toHaveBeenCalledWith(
			[{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } }],
			[sam]
		)
	})
})

describe('the line of a send waiting for an offline contact (#399)', () => {
	it.each([
		['none', 1, 'phone', 'Sends when Sara is back online'],
		['waking', 1, 'phone', 'Waking Sara’s phone…'],
		['waking', 1, 'tablet', 'Waking Sara’s tablet…'],
		[
			'noAnswer',
			1,
			'phone',
			'Sara’s phone didn’t answer. It sends when Waft opens there.',
		],
		['waking', 2, 'phone', 'Waking Sara’s devices…'],
		[
			'none',
			2,
			'computer',
			'Sends to the first of Sara’s devices that comes online',
		],
		[
			'noAnswer',
			2,
			'phone',
			'Sends to the first of Sara’s devices that comes online',
		],
	] as const)('%s, %d device(s), %s', (wake, devices, kind, line) => {
		expect(waitingStatus(wake, 'Sara', devices, kind, t)).toBe(line)
	})
})

describe('a person with two devices (#129)', () => {
	afterEach(cleanup)

	it('shows once and sends to the device that is online', async () => {
		const send = vi.fn(async () => ({ transfer: 't1', queued: [] }))
		// The core says both are one person (`Contact.person`, #347).
		const sara = (id: string, online: boolean) => ({
			id,
			name: `Sara ${id}`,
			kind: 'person',
			blocked: false,
			pairedAtMs: 0,
			online,
			person: 'laptop',
		})
		const client = {
			onEvent: () => () => {},
			onExternalItems: () => () => {},
			listTransfers: async () => [],
			takeExternalItems: async () => [
				{
					items: [
						{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
					],
					to: null,
				},
			],
			listContacts: async () => [sara('phone', false), sara('laptop', true)],
			listNearby: async () => [],
			listOutbox: async () => [],
			listHistory: async () => [],
			send,
			firewallBlocksWaft: async () => 'no' as const,
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={withActivity(client)}>
					<TransfersProvider>
						<SenderProvider>
							<SendPage />
						</SenderProvider>
					</TransfersProvider>
				</CoreProvider>
			</MemoryRouter>
		)
		await act(async () => {})
		const faces = screen.getAllByRole('button', { name: /Sara/ })
		expect(faces).toHaveLength(1)
		fireEvent.click(faces[0] as HTMLElement)
		fireEvent.click(screen.getByRole('button', { name: /^Send to / }))
		await act(async () => {})
		expect(send).toHaveBeenCalledWith(expect.anything(), [
			{ kind: 'contact', id: 'laptop' },
		])
	})
})

describe('the Sending screen', () => {
	beforeEach(() => {
		vi.useFakeTimers()
	})
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	const two = async () => [
		{
			items: [
				{ name: 'a.jpg', size: 10, source: { kind: 'path', path: 'a.jpg' } },
				{ name: 'b.mp4', size: 30, source: { kind: 'path', path: 'b.mp4' } },
			],
			to: null,
		},
	]

	it('says which file is on its way', async () => {
		const send = await sending({
			takeExternalItems: two,
		} as unknown as Partial<WaftClient>)
		const file = { name: 'a.txt', size: 1 }
		send.publish({ items: [file, file] })
		send.progress(5, 40)
		expect(text(/^1 of 2 · Sending$/)).not.toBeNull()
		send.progress(15, 40)
		expect(text(/^2 of 2 · Sending$/)).not.toBeNull()
	})

	it('sends to the selected unpaired Waft phone even when two share a name', async () => {
		const send = vi.fn(async () => ({
			transfer: 't1',
			queued: [],
			missing: [],
		}))
		await openSend({
			send,
			listNearby: async () =>
				['one', 'two'].map((id) => ({
					id,
					name: 'Pixel',
					app: 'waft',
					deviceKind: 'phone',
					photo: null,
					appName: null,
					overBluetooth: id === 'two',
				})),
		})
		fireEvent.click(screen.getByRole('button', { name: /Sam/, pressed: true }))
		const phones = screen.getAllByRole('button', { name: /Pixel.*Unpaired/ })
		fireEvent.click(phones[1] as HTMLElement)
		expect(phones.map((p) => p.getAttribute('aria-pressed'))).toEqual([
			'false',
			'true',
		])
		fireEvent.click(screen.getByRole('button', { name: /^Send to / }))
		await wait(0)
		expect(send).toHaveBeenCalledWith(expect.anything(), [
			{ kind: 'nearby', deviceId: 'two' },
		])
	})

	it('names no file for LocalSend, which sends several at once', async () => {
		const deviceId = 'localsend:pixel'
		const send = await sending(
			{
				takeExternalItems: two,
				listNearby: async () => [
					{ id: deviceId, name: 'Pixel', app: 'localSend' },
				],
			} as unknown as Partial<WaftClient>,
			['Pixel']
		)
		const key = `nearby:${deviceId}`
		send.publish({
			recipients: [{ kind: 'nearby', deviceId }],
			states: { [key]: { kind: 'transferring' } },
			progress: { [key]: { done: 15, total: 40 } },
		})
		expect(text(/^Sending$/)).not.toBeNull()
		expect(text(/of 2/)).toBeNull()
	})

	it('names each stage, through to the wait for their confirmation', async () => {
		let started = (_: object) => {}
		const send = await sending({
			send: () => new Promise((resolve) => (started = resolve)),
		} as unknown as Partial<WaftClient>)
		expect(text(/^Preparing…$/)).not.toBeNull()
		await act(async () => started({ transfer: 't1', queued: [] }))
		send.publish({ states: {} })
		expect(text(/^Connecting to Sam…$/)).not.toBeNull()
		send.publish({ states: { 'contact:sam': { kind: 'waiting' } } })
		expect(text(/^Waiting for them to accept$/)).not.toBeNull()
		send.publish({ states: { 'contact:sam': { kind: 'transferring' } } })
		send.route('relay')
		await wait(5_000)
		send.progress(30, 40)
		expect(text(/slower/)).not.toBeNull()
		send.progress(40, 40)
		// However long they take to say so, it isn't done, and can be cancelled.
		await wait(60_000)
		expect(text(/^Waiting for confirmation$/)).not.toBeNull()
		expect(button('Cancel')).not.toBeNull()
		expect(button('Send more')).toBeNull()
		// Nothing moves any more, so there is nothing to speed up.
		expect(text(/slower/)).toBeNull()
		send.deliver()
		expect(text(/^Delivered$/)).not.toBeNull()
	})

	const entry = { id: 'o1', contact: 'sam', items: [], createdAtMs: 0 }
	const queued = () =>
		sending({
			send: async () => ({
				transfer: null,
				queued: [{ ...entry, state: { kind: 'queued' } }],
			}),
		} as unknown as Partial<WaftClient>)
	const outbox = (state: object | null, wake = 'none') =>
		({
			kind: 'outbox',
			data: state ? [{ ...entry, state, wake }] : [],
		}) as unknown as CoreEvent

	/** The core's word that the entry left the Outbox, and its last try: its
	 * own id when none ran. */
	const left = (transfer = entry.id) =>
		({
			kind: 'activity',
			data: [
				{
					id: entry.id,
					to: sam,
					place: 'left',
					transfer,
					outbox: entry.id,
					standby: null,
					history: null,
				},
			],
		}) as CoreEvent

	/** The core's record of how a held send ended, under the entry's id. */
	const heldEnd = (outcome: object, delivery: Delivery) =>
		({
			kind: 'transfers',
			data: [
				{
					id: entry.id,
					direction: 'send',
					items: [],
					recipients: [sam],
					done: 0,
					total: 0,
					states: {},
					results: got(delivery),
					progress: {},
					routes: {},
					route: 'held',
					link: null,
					linkExpiresAtMs: null,
					wormholeCode: null,
					cancelling: false,
					outcome,
				},
			],
		}) as unknown as CoreEvent

	it('keeps an offline contact on screen until a holder delivers it', async () => {
		const send = await queued()
		expect(text(/^Sends when Sam is back online$/)).not.toBeNull()
		expect(
			screen.getByRole('heading', { name: 'Waiting to send' })
		).toBeTruthy()
		// Only this device has it: closing Waft stops it (#591).
		expect(text(/^1 send waits on this device/)).not.toBeNull()
		expect(text(/^You can close Waft/)).toBeNull()

		send.emit(
			outbox({ kind: 'held', holder: 'pc', holderName: 'Office PC', root: 'r' })
		)
		// The row draws where it is (#846); its words say only what that can't.
		expect(stops()).toEqual([
			expect.stringMatching(/This device.*Sent/),
			expect.stringMatching(/Office PC.*Holding it/),
			expect.stringMatching(/Sam.*Not yet/),
		])
		expect(text(/^You can close Waft\.$/)).not.toBeNull()
		expect(text(/^Arrives when Sam is back online$/)).not.toBeNull()
		expect(text(/^Held on Office PC/)).toBeNull()
		expect(text(/waits on this device/)).toBeNull()

		// The holder delivered: the core records its end, then the entry goes,
		// so the row never reads "Cancelled" in between.
		send.emit(heldEnd({ kind: 'completed' }, 'delivered'))
		expect(text(/Cancelled/)).toBeNull()
		send.emit(outbox(null))
		expect(text(/Cancelled/)).toBeNull()
		send.emit(left())
		expect(text(/Cancelled/)).toBeNull()
		expect(text(/^Delivered$/)).not.toBeNull()
		expect(screen.getByRole('heading', { name: 'Sent' })).toBeTruthy()
	})

	it.each([
		['declined' as const, { kind: 'declined' }, /^Declined/],
		['expired' as const, { kind: 'heldExpired' }, /^Expired: not delivered$/],
		[
			'removed' as const,
			{ kind: 'heldRemoved' },
			/^Not delivered: the holder removed it$/,
		],
	])('shows a held send that ended %s', async (ended, outcome, words) => {
		const send = await queued()
		send.emit(
			outbox({ kind: 'held', holder: 'pc', holderName: 'Office PC', root: 'r' })
		)
		send.emit(heldEnd(outcome, ended))
		send.emit(outbox(null))
		send.emit(left())
		expect(text(words)).not.toBeNull()
	})

	const both = {
		listContacts: async () =>
			[
				['sam', 'Sam'],
				['ana', 'Ana'],
			].map(([id, name]) => ({
				id,
				name,
				kind: 'person',
				blocked: false,
				pairedAtMs: 0,
				online: true,
			})),
	} as unknown as Partial<WaftClient>

	it('counts who got it, and never flashes Sent on the way (#584)', async () => {
		const send = await sending(both, ['Ana'])
		const results = (sam: Delivery, ana: Delivery) => ({
			'contact:sam': { delivery: sam, items: null },
			'contact:ana': { delivery: ana, items: null },
		})
		const heading = () => screen.getByRole('heading', { level: 1 }).textContent
		send.publish({
			recipients: [sam, ana],
			results: results('pending', 'pending'),
		})
		expect(heading()).toBe('Sending')
		send.publish({ results: results('delivered', 'pending') })
		expect(heading()).toBe('Sending')
		// Stopped for Ana after Sam had it.
		send.publish({
			results: results('delivered', 'cancelled'),
			outcome: { kind: 'cancelled' },
		})
		expect(heading()).toBe('1 of 2 delivered')
		expect(screen.getByText('1 cancelled')).toBeTruthy()
		expect(text(/^Cancelled$/)).not.toBeNull()
		expect(
			screen.getByRole('button', { name: 'Send again to Ana' })
		).toBeTruthy()
	})

	it('retries who it failed for, and keeps who has it (#593)', async () => {
		const result = (delivery: Delivery) => ({ delivery, items: null })
		const record = (change: Partial<HistoryEntry['retries']>, now: Delivery) =>
			[
				{
					id: 't1',
					direction: 'send',
					recipients: [sam, ana],
					sources: [{ name: 'a.txt', size: 1 }],
					missed: [ana],
					queued: [],
					results: {
						'contact:sam': result('delivered'),
						'contact:ana': result(now),
					},
					retries: { to: [], running: [], rows: [], ...change },
					// What the core says is next for Ana, and which ids are this row's.
					next: change.to ? { 'contact:ana': 'retryFailed' } : {},
					standsFor: ['t1', ...(change.rows ?? [])],
				},
			] as unknown as HistoryEntry[]
		const retryFailed = vi.fn(async () => [
			{ to: ana, transfer: 't2', entry: null },
		])
		const send = await sending({ ...both, retryFailed } as never, ['Ana'])
		const ended = {
			recipients: [sam, ana],
			results: {
				'contact:sam': result('delivered'),
				'contact:ana': result('failed'),
			},
			outcome: { kind: 'completed' },
		} as Partial<TransferStatus>
		send.publish(ended)
		send.emit({ kind: 'history', data: record({ to: [ana] }, 'failed') })
		expect(screen.queryByRole('button', { name: /^Send again/ })).toBeNull()
		const retry = screen.getByRole('button', { name: 'Retry failed for Ana' })
		fireEvent.click(retry)
		await act(async () => {})
		expect(retryFailed).toHaveBeenCalledExactlyOnceWith('t1', [ana])
		expect(screen.queryByRole('button', { name: /^Retry failed/ })).toBeNull()
		// It arrives, and the row of the whole send says so.
		send.emit({
			kind: 'history',
			data: record({ running: [], rows: ['t2'] }, 'delivered'),
		})
		send.emit({
			kind: 'transfers',
			data: [
				{ ...ended, id: 't1', direction: 'send', states: {}, progress: {} },
				{
					id: 't2',
					direction: 'send',
					items: [{ name: 'a.txt', size: 1 }],
					recipients: [ana],
					states: {},
					progress: {},
					routes: {},
					results: { 'contact:ana': result('delivered') },
					outcome: { kind: 'completed' },
				},
			],
		} as never)
		expect(screen.getByRole('heading', { name: 'Sent' })).toBeTruthy()
	})

	it('follows a recipient the core moved to the Outbox (#584)', async () => {
		// The core says where each recipient is; this one says it by hand.
		const send = await sending({ listActivity: async () => [] })
		send.publish({
			states: { 'contact:sam': { kind: 'queued', entry: 'o1' } },
			results: got('queued'),
			outcome: { kind: 'completed' },
		})
		expect(
			screen.getByRole('heading', { name: 'Waiting to send' })
		).toBeTruthy()
		send.emit(outbox({ kind: 'queued' }))
		// Its row is the send's, found by the transfer the screen was given.
		send.emit({
			kind: 'activity',
			data: [
				{
					id: 't1',
					to: sam,
					place: 'waiting',
					transfer: null,
					outbox: 'o1',
					standby: null,
					history: null,
				},
			],
		})
		expect(
			text(/^Sam is online\. Waft keeps trying to send it\.$/)
		).not.toBeNull()
	})

	it('says nobody answered, not that they declined, and offers to ask again (#773)', async () => {
		const send = await sending()
		send.publish({
			states: {
				'contact:sam': { kind: 'failed', error: { kind: 'noAnswer' } },
			},
			results: got('noAnswer'),
			outcome: { kind: 'failed', error: { kind: 'noAnswer' } },
		})
		expect(screen.getByRole('heading', { name: 'No answer yet' })).toBeTruthy()
		expect(text(/Declined/)).toBeNull()
		expect(
			screen.getByRole('button', { name: 'Send again to Sam' })
		).toBeTruthy()
		// Nothing broke, so there is nothing to report.
		expect(screen.queryByRole('button', { name: /report/i })).toBeNull()
	})

	it('asks their device before it offers a second copy (#584, #589)', async () => {
		const checkDelivery = vi.fn(async () => 'unknown')
		const send = await sending({ checkDelivery } as never)
		send.publish({
			states: {
				'contact:sam': { kind: 'failed', error: { kind: 'unconfirmed' } },
			},
			results: got('unconfirmed'),
			outcome: { kind: 'failed', error: { kind: 'unconfirmed' } },
		})
		// The core says to ask Sam's device first.
		send.emit({
			kind: 'history',
			data: [
				{
					id: 't1',
					direction: 'send',
					recipients: [sam],
					results: got('unconfirmed'),
					queued: [],
					retries: { to: [], running: [], rows: [] },
					next: { 'contact:sam': 'check' },
				},
			],
		} as never)
		expect(
			screen.getByRole('heading', { name: 'Delivery unconfirmed' })
		).toBeTruthy()
		expect(text(/^Their device didn't confirm/)).not.toBeNull()
		expect(screen.queryByRole('button', { name: /^Send again/ })).toBeNull()
		fireEvent.click(
			screen.getByRole('button', { name: 'Check delivery with Sam' })
		)
		expect(checkDelivery).toHaveBeenCalledWith('t1', sam)
		await act(async () => {})
		expect(
			screen.getByRole('button', { name: 'Send again to Sam' })
		).toBeTruthy()
		expect(screen.getByRole('status').textContent).toMatch(/second copy/)
	})

	it('waits for a queued send that the Outbox list has not caught up with', async () => {
		const send = await queued()
		// A list from before the send queued it: not a sign the entry left.
		send.emit({ kind: 'outbox', data: [] } as unknown as CoreEvent)
		expect(text(/Cancelled/)).toBeNull()
		expect(text(/^Sends when Sam is back online$/)).not.toBeNull()
	})

	it('goes back to waiting when a delivery fails and the Outbox queues it again', async () => {
		const send = await queued()
		send.emit(outbox({ kind: 'queued' }))
		send.emit(outbox({ kind: 'delivering', transfer: 't1' }))
		expect(text(/^Sam: Sending$/)).not.toBeNull()

		send.emit(outbox({ kind: 'queued' }))
		expect(
			text(/^Sam is online\. Waft keeps trying to send it\.$/)
		).not.toBeNull()
	})

	it('says while it wakes an offline phone, then that it did not answer (#399)', async () => {
		const send = await queued()
		send.emit(outbox({ kind: 'queued' }, 'waking'))
		expect(text(/^Waking Sam’s phone…$/)).not.toBeNull()
		send.emit(outbox({ kind: 'queued' }, 'noAnswer'))
		expect(
			text(/^Sam’s phone didn’t answer\. It sends when Waft opens there\.$/)
		).not.toBeNull()
		send.emit(outbox({ kind: 'queued' }, 'none'))
		expect(
			text(/^Sam is online\. Waft keeps trying to send it\.$/)
		).not.toBeNull()
	})

	it('says Cancelled when the send leaves the Outbox without ending', async () => {
		const send = await queued()
		send.emit(
			outbox({ kind: 'held', holder: 'pc', holderName: 'Office PC', root: 'r' })
		)
		send.emit(outbox(null))
		send.emit(left())
		expect(text(/^Cancelled$/)).not.toBeNull()
	})

	it('shows how a send ended from its last try, once its entry has left', async () => {
		const send = await queued()
		send.emit(outbox({ kind: 'queued' }))
		// Delivered by its own try and gone before this screen drew either: the
		// core saw both lists and says which try it was.
		send.deliver()
		send.emit(outbox(null))
		send.emit(left('t1'))
		expect(text(/Cancelled/)).toBeNull()
		expect(text(/^Delivered$/)).not.toBeNull()
	})

	it('says why a send stopped when its files are gone', async () => {
		const send = await queued()
		send.emit({
			kind: 'outbox',
			data: [{ ...entry, state: { kind: 'stale' }, filesGone: true }],
		} as unknown as CoreEvent)
		expect(
			text(/^The file was moved or deleted, so this can.t be sent again$/)
		).not.toBeNull()
	})

	it('cancels an offline send still copying to a holder, Outbox entry and all', async () => {
		const cancelOutbox = vi.fn(async () => null)
		const send = await sending({
			send: async () => ({
				transfer: null,
				queued: [{ ...entry, state: { kind: 'queued' } }],
			}),
			cancelOutbox,
		} as unknown as Partial<WaftClient>)
		send.emit(
			outbox({
				kind: 'copying',
				holder: 'pc',
				holderName: 'Office PC',
				done: 1,
				total: 4,
			})
		)
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		expect(cancelOutbox).toHaveBeenCalledWith('o1')
	})

	describe('a copy kept beside an offer still waiting (ADR 0013)', () => {
		const desk = {
			id: 'pc',
			name: 'Office PC',
			kind: 'myDevice',
			blocked: false,
			pairedAtMs: 0,
			online: false,
		}
		const sam_ = {
			...desk,
			id: 'sam',
			name: 'Sam',
			kind: 'person',
			online: true,
		}
		it('keeps device and person selections independent across the two groups', async () => {
			await openSend({
				listContacts: async () => [sam_, desk],
			} as unknown as Partial<WaftClient>)
			const person = screen.getByRole('button', { name: /Sam/, pressed: true })
			const device = screen.getByRole('button', { name: /Office PC/ })
			expect(person.getAttribute('aria-pressed')).toBe('true')
			expect(device.getAttribute('aria-pressed')).toBe('false')
			fireEvent.click(device)
			expect(device.getAttribute('aria-pressed')).toBe('true')
			expect(person.getAttribute('aria-pressed')).toBe('true')
		})

		const beside = (state: object) =>
			({
				kind: 'outbox',
				data: [{ ...entry, alongside: 't1', state }],
			}) as unknown as CoreEvent
		const waiting = async () => {
			const send = await sending({
				listContacts: async () => [sam_, desk],
			} as unknown as Partial<WaftClient>)
			send.publish({ states: { 'contact:sam': { kind: 'waiting' } } })
			return send
		}

		it('shows how far the copy got', async () => {
			const send = await waiting()
			send.emit(
				beside({
					kind: 'copying',
					holder: 'pc',
					holderName: 'Office PC',
					done: 40,
					total: 100,
				})
			)
			expect(text(/^Copying to Office PC… 40%$/)).not.toBeNull()
			expect(stops()).toEqual([
				expect.stringMatching(/This device.*Copying/),
				expect.stringMatching(/Office PC.*40%/),
				expect.stringMatching(/Sam.*Not yet/),
			])
			expect(
				screen.getByRole('progressbar').getAttribute('aria-valuenow')
			).toBe('40')
		})

		it('once held, finishes without a Cancel that would delete the copy', async () => {
			const send = await waiting()
			send.emit(
				beside({
					kind: 'held',
					holder: 'pc',
					holderName: 'Office PC',
					root: 'r',
				})
			)
			expect(stops()[1]).toMatch(/Office PC.*Holding it/)
			expect(text(/^You can close Waft\.$/)).not.toBeNull()
			// They are online: it waits for their answer, not for them to return.
			expect(text(/^Waiting for them to accept$/)).not.toBeNull()
			expect(button('Cancel')).toBeNull()
			expect(button('Send more')).not.toBeNull()
		})
	})

	it('says it is still connecting, with nothing to hand over yet', async () => {
		const send = await sending()
		send.publish({ states: { 'contact:sam': { kind: 'connecting' } } })
		expect(text(/^Connecting to Sam…$/)).not.toBeNull()
		expect(text(/Waiting for them to accept/)).toBeNull()
	})

	it('shows a cancel as requested until the core says how it ended', async () => {
		const cancelTransfer = vi.fn(async () => null)
		const send = await sending({ cancelTransfer } as Partial<WaftClient>)
		const cancel = screen.getByRole('button', { name: 'Cancel' })
		fireEvent.click(cancel)
		await wait(0)
		send.publish({ cancelling: true })
		expect(text(/^Cancellation requested$/)).not.toBeNull()
		expect(text(/^Cancelled$/)).toBeNull()
		// Asked once, and the button keeps keyboard focus while it waits.
		fireEvent.click(cancel)
		await wait(0)
		expect(cancelTransfer).toHaveBeenCalledOnce()
		expect(cancel.getAttribute('aria-disabled')).toBe('true')
		expect(cancel.hasAttribute('disabled')).toBe(false)
		// Nobody got it: back to the files, still picked.
		send.publish({
			cancelling: false,
			results: got('cancelled'),
			outcome: { kind: 'cancelled' },
		})
		await wait(0)
		expect(screen.getByRole('button', { name: /^Send to / })).toBeTruthy()
	})

	it('says delivered when the save beat the cancel', async () => {
		const send = await sending({
			cancelTransfer: async () => null,
		} as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		send.publish({ cancelling: true })
		send.publish({
			cancelling: false,
			results: got('delivered'),
			outcome: { kind: 'completed' },
		})
		await wait(0)
		expect(text(/^Delivered$/)).not.toBeNull()
		expect(button('Send more')).not.toBeNull()
	})

	it('keeps a cancelled send on screen when someone has part of it', async () => {
		const send = await sending(
			{ ...both, cancelTransfer: async () => null } as Partial<WaftClient>,
			['Ana']
		)
		send.publish({ recipients: [sam, ana] })
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		send.publish({
			results: {
				'contact:sam': {
					delivery: 'partial',
					items: {
						total: 3,
						delivered: 2,
						skipped: 0,
						failed: 0,
						unconfirmed: 0,
						cancelled: 1,
					},
				},
				'contact:ana': { delivery: 'cancelled', items: null },
			},
			outcome: { kind: 'cancelled' },
		})
		await wait(0)
		expect(text(/^2 of 3 delivered · 1 cancelled$/)).not.toBeNull()
		expect(text(/^Cancelled$/)).not.toBeNull()
	})

	it('cancels a send still being prepared once it has started', async () => {
		const cancelTransfer = vi.fn(async () => null)
		let started = (_: object) => {}
		await sending({
			send: () => new Promise((resolve) => (started = resolve)),
			cancelTransfer,
		} as unknown as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		expect(text(/^Cancellation requested$/)).not.toBeNull()
		expect(cancelTransfer).not.toHaveBeenCalled()
		await act(async () => started({ transfer: 't1', queued: [] }))
		expect(cancelTransfer).toHaveBeenCalledWith('t1')
	})

	it('cancels the sends under way and the offline ones in the Outbox', async () => {
		const cancelTransfer = vi.fn(async () => null)
		const cancelOutbox = vi.fn(async () => null)
		await sending({
			listContacts: async () =>
				['Sam', 'Ana'].map((name) => ({
					id: name.toLowerCase(),
					name,
					kind: 'person',
					blocked: false,
					pairedAtMs: 0,
					online: name === 'Sam',
				})),
			send: async () => ({
				transfer: 't1',
				queued: [{ ...entry, contact: 'ana', state: { kind: 'queued' } }],
			}),
			cancelTransfer,
			cancelOutbox,
			// Pick Ana too before sending.
			onPick: () =>
				fireEvent.click(screen.getByRole('button', { name: /Ana/ })),
		} as unknown as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		expect(cancelTransfer).toHaveBeenCalledWith('t1')
		expect(cancelOutbox).toHaveBeenCalledWith('o1')
	})

	it('cancels the sends under way but keeps one a holder already holds', async () => {
		const cancelTransfer = vi.fn(async () => null)
		const cancelOutbox = vi.fn(async () => null)
		const send = await sending({
			listContacts: async () =>
				['Sam', 'Ana'].map((name) => ({
					id: name.toLowerCase(),
					name,
					kind: 'person',
					blocked: false,
					pairedAtMs: 0,
					online: name === 'Sam',
				})),
			send: async () => ({
				transfer: 't1',
				queued: [{ ...entry, contact: 'ana', state: { kind: 'queued' } }],
			}),
			cancelTransfer,
			cancelOutbox,
			onPick: () =>
				fireEvent.click(screen.getByRole('button', { name: /Ana/ })),
		} as unknown as Partial<WaftClient>)
		send.emit({
			kind: 'outbox',
			data: [
				{
					...entry,
					contact: 'ana',
					state: {
						kind: 'held',
						holder: 'pc',
						holderName: 'Office PC',
						root: 'r',
					},
				},
			],
		} as unknown as CoreEvent)
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		expect(cancelTransfer).toHaveBeenCalledWith('t1')
		expect(cancelOutbox).not.toHaveBeenCalled()
	})

	it('asks before stopping a send that has run a while', async () => {
		const cancelTransfer = vi.fn(async () => null)
		const send = await sending({ cancelTransfer } as Partial<WaftClient>)
		send.progress(1, 100)
		await wait(10_000)
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		expect(cancelTransfer).not.toHaveBeenCalled()
		fireEvent.click(screen.getByRole('button', { name: 'Keep sending' }))
		await wait(0)
		expect(cancelTransfer).not.toHaveBeenCalled()
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		fireEvent.click(screen.getByRole('button', { name: 'Stop sending' }))
		await wait(0)
		expect(cancelTransfer).toHaveBeenCalledWith('t1')
	})

	it("doesn't open a stop sheet the last send outran on the next send", async () => {
		const ids = ['t1', 't2']
		const send = await sending({
			// The next send is a new transfer, still asking, so it isn't done.
			send: async () => ({ transfer: ids.shift(), queued: [] }),
			pickFiles: async () => [
				{ name: 'b.txt', size: 1, source: { kind: 'path', path: 'b.txt' } },
			],
		} as unknown as Partial<WaftClient>)
		send.progress(1, 100)
		await wait(10_000)
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await wait(0)
		send.deliver()
		await wait(1_000)
		fireEvent.click(screen.getByRole('button', { name: 'Send more' }))
		await wait(0)
		fireEvent.click(screen.getByRole('button', { name: 'Files' }))
		await wait(0)
		fireEvent.click(screen.getByRole('button', { name: /Sam/ }))
		fireEvent.click(screen.getByRole('button', { name: /^Send to / }))
		await wait(1_000)
		expect(screen.queryByRole('dialog', { name: 'Stop sending?' })).toBeNull()
	})
})

describe('a Wormhole code share', () => {
	afterEach(cleanup)

	it('says when the person with the code declined, and offers a new code', async () => {
		const listeners = new Set<(event: CoreEvent) => void>()
		const client = {
			onEvent: (listener: (event: CoreEvent) => void) => {
				listeners.add(listener)
				return () => listeners.delete(listener)
			},
			onExternalItems: () => () => {},
			listTransfers: async () => [],
			takeExternalItems: async () => [
				{
					items: [
						{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
					],
					to: null,
				},
			],
			listContacts: async () => [],
			listNearby: async () => [],
			listOutbox: async () => [],
			listHistory: async () => [],
			send: async () => ({ transfer: 'w1', queued: [] }),
			firewallBlocksWaft: async () => 'no' as const,
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={withActivity(client)}>
					<TransfersProvider>
						<SenderProvider>
							<SendPage />
						</SenderProvider>
					</TransfersProvider>
				</CoreProvider>
			</MemoryRouter>
		)
		await act(async () => {})
		fireEvent.click(
			screen.getByRole('button', { name: 'Share a link or QR code' })
		)
		await act(async () => {})
		fireEvent.click(screen.getByRole('button', { name: 'Wormhole code' }))
		await act(async () => {})
		const status: TransferStatus = {
			id: 'w1',
			direction: 'send',
			items: [{ name: 'a.txt', size: 1 }],
			recipients: [{ kind: 'wormhole' }],
			done: 0,
			total: 1,
			states: {},
			results: {},
			progress: {},
			routes: {},
			route: null,
			link: null,
			linkExpiresAtMs: null,
			wormholeCode: '7-guitar-revenge',
			cancelling: false,
			outcome: { kind: 'declined' },
		}
		act(() => {
			for (const listener of listeners)
				listener({ kind: 'transfers', data: [status] })
		})
		expect(screen.getByText('The recipient declined')).toBeTruthy()
		expect(screen.getByRole('button', { name: 'New code' })).toBeTruthy()
	})
})

describe('a link share', () => {
	afterEach(() => {
		cleanup()
		vi.restoreAllMocks()
	})

	async function sharing() {
		const listeners = new Set<(event: CoreEvent) => void>()
		const cancelTransfer = vi.fn(async (_id: string) => null)
		let sends = 0
		const client = {
			onEvent: (listener: (event: CoreEvent) => void) => {
				listeners.add(listener)
				return () => listeners.delete(listener)
			},
			onExternalItems: () => () => {},
			listTransfers: async () => [],
			takeExternalItems: async () => [
				{
					items: [
						{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
					],
					to: null,
				},
			],
			listContacts: async () => [],
			listNearby: async () => [],
			listOutbox: async () => [],
			listHistory: async () => [],
			send: async () => ({ transfer: `link${++sends}`, queued: [] }),
			cancelTransfer,
			firewallBlocksWaft: async () => 'no' as const,
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={withActivity(client)}>
					<TransfersProvider>
						<SenderProvider>
							<SendPage />
						</SenderProvider>
					</TransfersProvider>
				</CoreProvider>
			</MemoryRouter>
		)
		await act(async () => {})
		fireEvent.click(
			screen.getByRole('button', { name: 'Share a link or QR code' })
		)
		await act(async () => {})
		const publish = (change: Partial<TransferStatus>) =>
			act(() => {
				const status: TransferStatus = {
					id: 'link1',
					direction: 'send',
					items: [{ name: 'a.txt', size: 1 }],
					recipients: [{ kind: 'link' }],
					done: 0,
					total: 1,
					states: {},
					results: { link: { delivery: 'pending', items: null } },
					progress: {},
					routes: {},
					route: null,
					link: 'https://usewaft.app/receive#x',
					linkExpiresAtMs: Date.now() + 60_000,
					wormholeCode: null,
					cancelling: false,
					outcome: null,
					...change,
				}
				for (const listener of listeners)
					listener({ kind: 'transfers', data: [status] })
			})
		return { publish, cancelTransfer, sent: () => sends }
	}
	const served = { link: { delivery: 'served' as const, items: null } }

	it('says served with no progress, keeps the link, and the result after stopping', async () => {
		const { publish, cancelTransfer } = await sharing()
		publish({ states: { link: { kind: 'transferring' } } })
		expect(screen.queryByText('Download served')).toBeNull()

		publish({ results: served })
		expect(screen.getByText('Download served')).toBeTruthy()
		expect(screen.getByText('https://usewaft.app/receive#x')).toBeTruthy()

		fireEvent.click(screen.getByRole('button', { name: 'Stop sharing' }))
		await act(async () => {})
		expect(cancelTransfer).toHaveBeenCalledWith('link1')
		publish({ results: served, outcome: { kind: 'completed' } })
		expect(screen.getByText('Download served')).toBeTruthy()
		expect(screen.queryByText('https://usewaft.app/receive#x')).toBeNull()
		expect(screen.getByRole('button', { name: 'Send more' })).toBeTruthy()
	})

	it('says why no link could be made, and offers another try', async () => {
		const { publish, sent } = await sharing()
		publish({ link: null })
		expect(screen.getByText('Making your link…')).toBeTruthy()
		publish({
			link: null,
			outcome: {
				kind: 'failed',
				error: { kind: 'network', reason: 'no relay; try again' },
			},
		})
		expect(screen.queryByText('Making your link…')).toBeNull()
		expect(screen.getByText("Couldn't make a link")).toBeTruthy()
		expect(
			screen.getByText('Network problem: no relay; try again')
		).toBeTruthy()
		fireEvent.click(screen.getByRole('button', { name: 'Create new link' }))
		await act(async () => {})
		expect(sent()).toBe(2)
	})

	it('offers a new link when nobody used it in time', async () => {
		const { publish, sent } = await sharing()
		publish({
			results: { link: { delivery: 'expired', items: null } },
			outcome: { kind: 'expired' },
		})
		expect(screen.getByText('This link has expired')).toBeTruthy()
		expect(screen.queryByText('Download served')).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Create new link' }))
		await act(async () => {})
		expect(sent()).toBe(2)
	})
})

describe('changing what to send', () => {
	afterEach(() => {
		cleanup()
		vi.restoreAllMocks()
	})

	const file = (name: string) => ({
		name,
		size: 1,
		source: { kind: 'path', path: name },
	})

	async function choosing(shell: Partial<WaftClient> = {}) {
		const client = {
			onEvent: () => () => {},
			onExternalItems: () => () => {},
			listTransfers: async () => [],
			takeExternalItems: async () => [
				{
					items: ['a.txt', 'b.txt', 'c.txt', 'd.txt'].map(file),
					to: null,
				},
			],
			listContacts: async () => [],
			listNearby: async () => [],
			listOutbox: async () => [],
			listHistory: async () => [],
			firewallBlocksWaft: async () => 'no' as const,
			...shell,
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={withActivity(client)}>
					<TransfersProvider>
						<SenderProvider>
							<SendPage />
						</SenderProvider>
					</TransfersProvider>
				</CoreProvider>
			</MemoryRouter>
		)
		await screen.findByText('4 items')
		await act(async () => {})
	}
	const edit = () =>
		fireEvent.click(screen.getByRole('button', { name: 'Add or remove' }))

	it('stops a live link share, which would still serve a removed file', async () => {
		const cancelTransfer = vi.fn(async (_id: string) => null)
		await choosing({
			send: async () => ({ transfer: 'link1', queued: [], missing: [] }),
			cancelTransfer,
		} as Partial<WaftClient>)
		edit()
		fireEvent.click(
			screen.getByRole('button', { name: 'Share a link or QR code' })
		)
		await act(async () => {})
		// Closing the drawer (a swipe, or Escape) leaves the link live.
		fireEvent.keyDown(document.activeElement ?? document.body, {
			key: 'Escape',
		})
		fireEvent.click(await screen.findByRole('button', { name: 'Remove a.txt' }))
		await act(async () => {})
		expect(cancelTransfer).toHaveBeenCalledWith('link1')
	})

	it('removes one item, including those under "more"', async () => {
		await choosing()
		edit()
		expect(button('Remove d.txt')).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: '+ 1 more' }))
		fireEvent.click(screen.getByRole('button', { name: 'Remove b.txt' }))
		expect(screen.getByText('3 items')).toBeTruthy()
		expect(text(/^b\.txt$/)).toBeNull()
		expect(text(/^d\.txt$/)).toBeTruthy()
	})

	it('clears the selection, and Undo brings it back', async () => {
		const { toastManager } = await import('@/components/ui/toast')
		const add = vi.spyOn(toastManager, 'add').mockReturnValue('toast')
		await choosing()
		edit()
		fireEvent.click(screen.getByRole('button', { name: 'Clear selection' }))
		expect(text(/items$/)).toBeNull()
		const toast = add.mock.calls[0]?.[0]
		expect(toast?.title).toBe('Selection cleared')
		act(() =>
			toast?.actionProps?.onClick?.(
				{} as Parameters<NonNullable<typeof toast.actionProps.onClick>>[0]
			)
		)
		expect(screen.getByText('4 items')).toBeTruthy()
	})
})
