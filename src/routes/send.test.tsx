import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SenderProvider } from '@/components/sender/SenderProvider'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type { CoreEvent, Route, TransferStatus } from '@/core/types'
import { SendPage } from './send'

// The installed app; a browser always goes through the relay.
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
}))

// Window drag-and-drop needs a real webview.
vi.mock('@/hooks/useFileDrop', () => ({ useFileDrop: () => false }))

const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
const button = (name: string) => screen.queryByRole('button', { name })
const text = (words: RegExp) => screen.queryByText(words)

const sam = { kind: 'contact', id: 'sam' } as const

/** Sends one file to Sam on the Send screen; returns the client and the route switch. */
async function sending(shell: Partial<WaftClient> = {}) {
	const listeners = new Set<(event: CoreEvent) => void>()
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		onExternalItems: () => () => {},
		listTransfers: async () => [],
		takeExternalItems: async () => ({
			items: [
				{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
			],
			to: null,
		}),
		listContacts: async () => [
			{
				id: 'sam',
				name: 'Sam',
				kind: 'person',
				trusted: false,
				blocked: false,
				pairedAtMs: 0,
				online: true,
			},
		],
		listNearby: async () => [],
		listOutbox: async () => [],
		send: async () => ({ transfer: 't1', queued: [] }),
		firewallBlocksWaft: async () => false,
		...shell,
	} as unknown as WaftClient
	render(
		<MemoryRouter>
			<CoreProvider client={client}>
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
	fireEvent.click(screen.getByRole('button', { name: 'Send to Sam' }))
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
		progress: {},
		routes: {},
		route: null,
		link: null,
		linkExpiresAtMs: null,
		wormholeCode: null,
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
		route: (route: Route) =>
			publish({ route, routes: { 'contact:sam': route } }),
		finish: () => publish({ outcome: { kind: 'completed' } }),
		progress: (done: number, total: number) =>
			publish({ done, total, progress: { 'contact:sam': { done, total } } }),
		deliver: () =>
			publish({
				states: { 'contact:sam': { kind: 'done' } },
				outcome: { kind: 'completed' },
			}),
		/** Any other core event, such as the Outbox changing. */
		emit: (event: CoreEvent) =>
			act(() => {
				for (const listener of listeners) listener(event)
			}),
	}
}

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
		let blocked = true
		const allowThroughFirewall = vi.fn(async () => {
			blocked = false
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
			firewallBlocksWaft: async () => true,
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

	it('waits for Windows without asking twice or dropping focus', async () => {
		const allowThroughFirewall = vi.fn(() => new Promise<null>(() => {}))
		const send = await sending({
			firewallBlocksWaft: async () => true,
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
			takeExternalItems: async () => ({
				items: [
					{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
				],
				to: 'sam',
			}),
			listContacts: async () => [],
			listNearby: async () => [],
			listOutbox: async () => [],
			send,
			firewallBlocksWaft: async () => false,
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={client}>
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

describe('the Sending screen', () => {
	beforeEach(() => {
		vi.useFakeTimers()
	})
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	const two = async () => ({
		items: [
			{ name: 'a.jpg', size: 10, source: { kind: 'path', path: 'a.jpg' } },
			{ name: 'b.mp4', size: 30, source: { kind: 'path', path: 'b.mp4' } },
		],
		to: null,
	})

	it('says which file is on its way', async () => {
		const send = await sending({
			takeExternalItems: two,
		} as unknown as Partial<WaftClient>)
		send.progress(5, 40)
		expect(text(/^1 of 2 · Sending$/)).not.toBeNull()
		send.progress(15, 40)
		expect(text(/^2 of 2 · Sending$/)).not.toBeNull()
	})

	it('keeps an offline contact on screen until a holder delivers it', async () => {
		const entry = {
			id: 'o1',
			contact: 'sam',
			items: [],
			createdAtMs: 0,
		}
		const send = await sending({
			send: async () => ({
				transfer: null,
				queued: [{ ...entry, state: { kind: 'queued' } }],
			}),
		} as unknown as Partial<WaftClient>)
		expect(text(/Waiting for them to come online/)).not.toBeNull()
		expect(screen.getByRole('heading', { name: 'Sending' })).toBeTruthy()

		send.emit({
			kind: 'outbox',
			data: [
				{
					...entry,
					state: {
						kind: 'held',
						holder: 'pc',
						holderName: 'Office PC',
						root: 'r',
					},
				},
			],
		} as unknown as CoreEvent)
		expect(
			text(/Held on Office PC: delivers when Sam is online/)
		).not.toBeNull()

		// Sam is back: the Outbox delivers it as its own transfer, then lets the entry go.
		send.emit({
			kind: 'outbox',
			data: [{ ...entry, state: { kind: 'delivering', transfer: 't1' } }],
		} as unknown as CoreEvent)
		send.emit({ kind: 'outbox', data: [] } as unknown as CoreEvent)
		send.deliver()
		expect(text(/^Delivered$/)).not.toBeNull()
		expect(screen.getByRole('heading', { name: 'Sent' })).toBeTruthy()
	})
})
