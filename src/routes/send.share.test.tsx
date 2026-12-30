import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { BrowserRouter, MemoryRouter } from 'react-router-dom'
import { afterEach, expect, it, vi } from 'vitest'
import { SenderProvider } from '@/components/sender/SenderProvider'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type { CoreEvent, ExternalItems, SendItem } from '@/core/types'
import { withActivity } from '@/lib/activity-fixture'
import { SendPage } from './send'

// jsdom has no Navigation API; React Router numbers its history entries.
vi.hoisted(() => {
	Object.assign(window, {
		navigation: {
			get currentEntry() {
				return { index: history.state?.idx ?? 0 }
			},
		},
	})
})
// A phone: what comes from outside is another app's share (#910).
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
	IS_MOBILE: true,
}))
vi.mock('@/components/sections/OpenAtLoginCard', () => ({
	OpenAtLoginCard: () => null,
}))
vi.mock('@/hooks/useFileDrop', () => ({ useFileDrop: () => false }))

afterEach(() => {
	cleanup()
	vi.useRealTimers()
})

const settle = () => act(async () => {})
const file = (name: string): SendItem => ({
	name,
	size: 1,
	files: null,
	source: { kind: 'path', path: name },
})
const shared = (name: string, to: string | null = null): ExternalItems => ({
	items: [file(name)],
	to,
	unreadable: 0,
})
const contact = (id: string, name: string) => ({
	id,
	name,
	person: id,
	kind: 'person',
	blocked: false,
	pairedAtMs: 0,
	online: true,
})
const tap = async (name: string | RegExp) => {
	fireEvent.click(screen.getByRole('button', { name }))
	await settle()
}
const title = () => screen.getByRole('heading', { level: 1 }).textContent

async function phone({
	Router = MemoryRouter as typeof BrowserRouter,
	waiting = [] as ExternalItems[],
	contacts = [
		contact('sara', 'Sara'),
		contact('omar', 'Omar'),
		contact('mum', 'Mum'),
		contact('ben', 'Ben'),
	],
	send = vi.fn(async (_items: SendItem[], _to: unknown) => ({
		transfer: 't1' as string | null,
		queued: [],
	})),
} = {}) {
	let listener: (items: ExternalItems) => void = () => {}
	const events = new Set<(event: CoreEvent) => void>()
	const cancelTransfer = vi.fn(async (_id: string) => null)
	const client = {
		onEvent: (l: (event: CoreEvent) => void) => {
			events.add(l)
			return () => events.delete(l)
		},
		onExternalItems: (l: typeof listener) => {
			listener = l
			return () => {}
		},
		takeExternalItems: async () => waiting,
		listTransfers: async () => [],
		listContacts: async () => contacts,
		listNearby: async () => [],
		listOutbox: async () => [],
		listHistory: async () => [],
		firewallBlocksWaft: async () => 'no' as const,
		pickFiles: async () => [file('picked.pdf')],
		createInviteLink: () => new Promise(() => {}),
		cancelTransfer,
		send,
	} as unknown as WaftClient
	render(
		<Router>
			<CoreProvider client={withActivity(client)}>
				<TransfersProvider>
					<SenderProvider>
						<SendPage />
					</SenderProvider>
				</TransfersProvider>
			</CoreProvider>
		</Router>
	)
	await settle()
	return {
		send,
		cancelTransfer,
		/** The core says who the contacts are now. */
		setContacts: async (next: typeof contacts) => {
			const event = { kind: 'contacts', data: next } as unknown as CoreEvent
			act(() => {
				for (const l of events) l(event)
			})
			await settle()
		},
		share: async (items: ExternalItems) => {
			act(() => listener(items))
			await settle()
		},
	}
}

// First: a sheet another test left open would still be going back.
it('leaves nothing behind a share, so Back returns to the app it came from', async () => {
	const { share } = await phone({ Router: BrowserRouter })
	await tap('Settings')
	expect([location.pathname, history.state.idx]).toEqual(['/settings', 1])
	await share(shared('beach.jpg'))
	await waitFor(() =>
		expect([location.pathname, history.state.idx]).toEqual(['/', 0])
	)
	expect(title()).toBe('Send to who?')
})

it('asks who at once, and one tap on the button sends to everyone picked', async () => {
	const { send } = await phone({ waiting: [shared('beach.jpg')] })
	expect(title()).toBe('Send to who?')
	expect(screen.getByText('beach.jpg')).toBeTruthy()
	await tap(/Sara/)
	expect(screen.getByRole('button', { name: 'Send to Sara' })).toBeTruthy()
	await tap(/Omar/)
	await tap(/Mum/)
	await tap(/Ben/)
	expect(
		screen.getByRole('button', { name: 'Send to Sara and 3 others' })
	).toBeTruthy()
	await tap(/Ben/)
	await tap(/Mum/)
	await tap('Send to Sara and Omar')
	expect(send).toHaveBeenCalledExactlyOnceWith(
		[file('beach.jpg')],
		[
			{ kind: 'contact', id: 'sara' },
			{ kind: 'contact', id: 'omar' },
		]
	)
})

it('asks the same of files picked in Waft', async () => {
	await phone()
	expect(title()).toBe('Send')
	await tap('Files')
	expect(title()).toBe('Send to who?')
	await tap('Add or remove')
	await tap('Files')
	expect(screen.getByText('2 items')).toBeTruthy()
})

it('sends a share on its own, and brings back the files picked before it', async () => {
	const { send, share } = await phone()
	await tap('Files')
	await tap(/Sara/)
	await share(shared('beach.jpg'))
	expect(screen.queryByText('picked.pdf')).toBeNull()
	// Sara was picked for the other files.
	expect(screen.getByRole('button', { name: /Sara/ }).ariaPressed).not.toBe(
		'true'
	)
	await tap(/Omar/)
	await tap('Send to Omar')
	expect(send.mock.calls[0]?.[0]).toEqual([file('beach.jpg')])

	// Another share, while that one is still on its way.
	await share(shared('sunset.jpg'))
	expect(screen.getByText('sunset.jpg')).toBeTruthy()
	await tap('Add or remove')
	await tap('Clear selection')
	expect(screen.getByText('picked.pdf')).toBeTruthy()
})

it('never sends a share to whoever the files before it were counting down to', async () => {
	vi.useFakeTimers()
	const { send, share } = await phone()
	await tap(/Sara/)
	await tap('Files')
	await share(shared('beach.jpg'))
	await act(() => vi.advanceTimersByTimeAsync(10_000))
	expect(send).not.toHaveBeenCalled()
	expect(title()).toBe('Send to who?')
})

it('keeps a share on screen when the favourite before it starts late', async () => {
	const { send } = await phone({
		waiting: [shared('direct.jpg', 'sara'), shared('beach.jpg')],
	})
	expect(send).toHaveBeenCalledExactlyOnceWith(
		[file('direct.jpg')],
		[{ kind: 'contact', id: 'sara' }]
	)
	expect(title()).toBe('Send to who?')
	expect(screen.getByText('beach.jpg')).toBeTruthy()
})

it('offers a link or adding someone when there is nobody, and keeps the files', async () => {
	const { send } = await phone({
		waiting: [shared('beach.jpg')],
		contacts: [],
	})
	await tap('Add a contact')
	expect(screen.getByRole('dialog')).toBeTruthy()
	fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' })
	await settle()
	expect(screen.getByText('beach.jpg')).toBeTruthy()
	fireEvent.click(
		screen.getByRole('button', {
			name: 'Share a link or QR code',
			hidden: true,
		})
	)
	await settle()
	expect(send).toHaveBeenCalledExactlyOnceWith(
		[file('beach.jpg')],
		[{ kind: 'link' }]
	)
	expect(screen.getByText('beach.jpg')).toBeTruthy()
})

it('keeps someone picked when another of their devices comes online', async () => {
	const sara = (phone: boolean) => [
		{ ...contact('phone', 'Sara'), person: 'sara', online: phone },
		{ ...contact('laptop', 'Sara'), person: 'sara', online: !phone },
	]
	const { send, setContacts } = await phone({
		waiting: [shared('beach.jpg')],
		contacts: sara(true),
	})
	// The last: one under the id from before may still be fading out.
	const face = () =>
		screen.getAllByRole('button', { name: /2 devices/ }).at(-1) as HTMLElement
	await tap(/Sara/)
	await setContacts(sara(false))
	expect(face().ariaPressed).toBe('true')
	fireEvent.click(face())
	await settle()
	expect(face().ariaPressed).toBe('false')
	expect(screen.queryByRole('button', { name: 'Send to Sara' })).toBeNull()
	fireEvent.click(face())
	await settle()
	await tap('Send to Sara')
	expect(send).toHaveBeenCalledExactlyOnceWith(
		[file('beach.jpg')],
		[{ kind: 'contact', id: 'laptop' }]
	)
})

it('does not cancel a share to a favourite along with the send before it', async () => {
	let n = 0
	const { share, cancelTransfer } = await phone({
		waiting: [shared('direct.jpg', 'sara')],
		send: vi.fn(async () => ({ transfer: `t${++n}`, queued: [] })),
	})
	await tap('Cancel')
	await share(shared('beach.jpg', 'omar'))
	expect(cancelTransfer.mock.calls).toEqual([['t1']])
})

it('leaves the Add sheet closed after a share to a favourite took its place', async () => {
	const { share } = await phone({
		waiting: [shared('beach.jpg')],
		send: vi.fn(async () => ({ transfer: null, queued: [] })),
	})
	await tap('Add')
	expect(screen.getByRole('dialog')).toBeTruthy()
	await share(shared('direct.jpg', 'sara'))
	expect(screen.getByText('beach.jpg')).toBeTruthy()
	expect(screen.queryByRole('dialog')).toBeNull()
})
