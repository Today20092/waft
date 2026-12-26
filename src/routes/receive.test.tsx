import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter, Route, Routes, useLocation } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { WaftError } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type { CoreEvent, TransferStatus } from '@/core/types'
import { ReceivePage } from './receive'

// The installed app: desktop unless a test says Android.
const platform = vi.hoisted(() => ({ android: false }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
	get IS_ANDROID() {
		return platform.android
	},
}))

const settle = () => act(async () => {})
const button = (name: string) => screen.queryByRole('button', { name })

/** Receives one file and lets the core report it finished. */
async function receiveFile(
	savedTo: string,
	revealInFolder = vi.fn(async (_path: string) => null)
) {
	const listeners = new Set<(event: CoreEvent) => void>()
	const emit = (event: CoreEvent) =>
		act(() => {
			for (const listener of listeners) listener(event)
		})
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		getSettings: async () => ({ downloadDir: { kind: 'default' } }),
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		listHistory: async () => [],
		listTransfers: async () => [],
		receive: async () => 't1',
		requestLink: async () => null,
		revealInFolder,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<TransfersProvider>
				<ToastProvider>
					<MemoryRouter>
						<ReceivePage />
					</MemoryRouter>
				</ToastProvider>
			</TransfersProvider>
		</CoreProvider>
	)
	fireEvent.change(screen.getByRole('textbox', { name: 'Link or code' }), {
		target: { value: 'ticket' },
	})
	fireEvent.click(screen.getByRole('button', { name: 'Receive' }))
	await settle()

	const items = [{ name: 'a.txt', size: 5 }]
	const outcome = { kind: 'completed' } as const
	emit({
		kind: 'transfers',
		data: [
			{
				id: 't1',
				direction: 'receive',
				items,
				recipients: [],
				done: 5,
				total: 5,
				states: {},
				results: {},
				progress: {},
				routes: {},
				route: null,
				link: null,
				linkExpiresAtMs: null,
				wormholeCode: null,
				cancelling: false,
				outcome,
			},
		],
	})
	emit({
		kind: 'history',
		data: [
			{
				id: 't1',
				direction: 'receive',
				items,
				recipients: [],
				route: null,
				outcome,
				queued: [],
				startedAtMs: 0,
				finishedAtMs: 1,
				sources: [],
				savedTo,
				peerName: null,
				missed: [],
				sendAgainTo: [],
				unverified: false,
				alreadyHere: false,
				needsAttention: false,
				results: {},
				retries: { to: [], running: [], rows: [] },
				next: {},
				standsFor: ['t1'],
			},
		],
	})
	return { revealInFolder }
}

describe('after a receive', () => {
	afterEach(() => {
		cleanup()
		platform.android = false
	})

	it('shows the received file in its folder', async () => {
		const { revealInFolder } = await receiveFile('C:\\Downloads\\a.txt')
		fireEvent.click(screen.getByRole('button', { name: 'Show in folder' }))
		await settle()
		expect(revealInFolder).toHaveBeenCalledWith('C:\\Downloads\\a.txt')
		expect(button('Done')).not.toBeNull()
	})

	it('says why when the file cannot be opened', async () => {
		await receiveFile(
			'C:\\Downloads\\a.txt',
			vi.fn(async () => {
				throw new WaftError({ kind: 'platform', reason: 'the file is gone' })
			})
		)
		fireEvent.click(screen.getByRole('button', { name: 'Show in folder' }))
		await settle()
		expect(screen.getByText("Couldn't open that")).not.toBeNull()
		expect(screen.getByText(/the file is gone/i)).not.toBeNull()
	})

	it('offers to open what arrived on Android, which cannot reveal it', async () => {
		platform.android = true
		const saved = 'content://media/external/downloads'
		const { revealInFolder } = await receiveFile(saved)
		expect(button('Show in folder')).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Open' }))
		await settle()
		expect(revealInFolder).toHaveBeenCalledWith(saved)
	})
})

function Sent() {
	return <p>{JSON.stringify(useLocation().state)}</p>
}

describe('a link that takes files', () => {
	afterEach(cleanup)

	it('opens the Send screen instead of receiving', async () => {
		const receive = vi.fn()
		const client = {
			onEvent: () => () => {},
			getSettings: async () => ({ downloadDir: { kind: 'default' } }),
			listHistory: async () => [],
			listTransfers: async () => [],
			questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
			requestLink: async () => null,
			receive,
		} as unknown as WaftClient
		render(
			<CoreProvider client={client}>
				<TransfersProvider>
					<MemoryRouter initialEntries={['/receive']}>
						<Routes>
							<Route path="/receive" element={<ReceivePage />} />
							<Route path="/" element={<Sent />} />
						</Routes>
					</MemoryRouter>
				</TransfersProvider>
			</CoreProvider>
		)
		fireEvent.change(screen.getByRole('textbox', { name: 'Link or code' }), {
			target: { value: ' peerdrop://v1/abc?m=push#t=x ' },
		})
		expect(button('Receive')).toBeNull()
		fireEvent.click(
			screen.getByRole('button', { name: 'Choose files to send' })
		)
		await settle()
		expect(
			screen.getByText('{"request":"peerdrop://v1/abc?m=push#t=x"}')
		).toBeTruthy()
		expect(receive).not.toHaveBeenCalled()
	})
})

describe('Receive idle', () => {
	afterEach(cleanup)

	// ADR 0014: in the apps, say most files need no action here.
	it('shows automatic arrivals and lets the user change the save folder', async () => {
		const patchSettings = vi.fn()
		const client = {
			pickFolder: async () => '/storage/0/Photos',
			patchSettings,
			onEvent: () => () => {},
			getSettings: async () => ({ downloadDir: { kind: 'default' } }),
			questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
			listHistory: async () => [],
			listTransfers: async () => [],
			requestLink: async () => null,
		} as unknown as WaftClient
		render(
			<CoreProvider client={client}>
				<TransfersProvider>
					<ToastProvider>
						<MemoryRouter>
							<ReceivePage />
						</MemoryRouter>
					</ToastProvider>
				</TransfersProvider>
			</CoreProvider>
		)
		await settle()
		expect(screen.getByText(/arrive on their own/)).not.toBeNull()
		fireEvent.click(
			screen.getByRole('button', {
				name: 'Change folder',
				description: 'Save to Downloads',
			})
		)
		await settle()
		expect(patchSettings).toHaveBeenCalledWith({
			downloadDir: { kind: 'path', path: '/storage/0/Photos' },
		})
	})
})

describe('while receiving', () => {
	afterEach(cleanup)

	const running = (more: Partial<TransferStatus> = {}): TransferStatus => ({
		id: 't1',
		direction: 'receive',
		items: [{ name: 'a.mov', size: 200 * 1024 * 1024 }],
		recipients: [{ kind: 'link' }],
		done: 60 * 1024 * 1024,
		total: 200 * 1024 * 1024,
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
		...more,
	})

	/** Opens Receive while the core already runs `transfer`, as after a tab switch. */
	async function opened(transfer: TransferStatus) {
		const cancelTransfer = vi.fn(async () => null)
		const listeners = new Set<(event: CoreEvent) => void>()
		const emit = (event: CoreEvent) =>
			act(() => {
				for (const listener of listeners) listener(event)
			})
		const client = {
			onEvent: (listener: (event: CoreEvent) => void) => {
				listeners.add(listener)
				return () => listeners.delete(listener)
			},
			getSettings: async () => ({ downloadDir: { kind: 'default' } }),
			questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
			listHistory: async () => [],
			listTransfers: async () => [transfer],
			requestLink: async () => null,
			cancelTransfer,
		} as unknown as WaftClient
		render(
			<CoreProvider client={client}>
				<TransfersProvider>
					<ToastProvider>
						<MemoryRouter>
							<ReceivePage />
						</MemoryRouter>
					</ToastProvider>
				</TransfersProvider>
			</CoreProvider>
		)
		await settle()
		return {
			cancelTransfer,
			emit,
			publish: (more: Partial<TransferStatus>) =>
				emit({ kind: 'transfers', data: [{ ...transfer, ...more }] }),
		}
	}

	it('shows a link receive still running after coming back to the tab', async () => {
		await opened(running())
		expect(screen.getByText('Receiving')).not.toBeNull()
		expect(screen.getAllByText(/a\.mov/)).not.toHaveLength(0)
	})

	it('says connecting until the sender says what is coming', async () => {
		await opened(running({ items: [], done: 0, total: 0 }))
		expect(screen.getByText('Connecting…')).not.toBeNull()
		expect(screen.queryByText(/Untitled|0 B/)).toBeNull()
	})

	it('asks before stopping a large receive', async () => {
		const { cancelTransfer } = await opened(running())
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await settle()
		expect(cancelTransfer).not.toHaveBeenCalled()
		fireEvent.click(screen.getByRole('button', { name: 'Stop receiving' }))
		await settle()
		expect(cancelTransfer).toHaveBeenCalledWith('t1')
	})

	const row = (words: RegExp) =>
		screen.queryByText(words, { selector: ':not([aria-live])' })

	it('says saving, or that a choice waits, once everything is here', async () => {
		const { publish, emit } = await opened(running())
		publish({ done: 200 * 1024 * 1024 })
		expect(row(/^Saving…$/)).not.toBeNull()
		const questions = (conflicts: { transfer: string; names: string[] }[]) =>
			emit({
				kind: 'questions',
				data: { offers: [], pairRequests: [], conflicts },
			})
		questions([{ transfer: 't1', names: ['a.mov'] }])
		expect(row(/Waiting for you to choose about the names/)).not.toBeNull()
		questions([])
		expect(row(/Saving…/)).not.toBeNull()
	})

	const part = {
		link: {
			delivery: 'partial' as const,
			items: {
				total: 3,
				delivered: 2,
				skipped: 0,
				failed: 0,
				unconfirmed: 0,
				cancelled: 1,
			},
		},
	}
	it.each([
		['nothing was saved', 'cancelled', {}, 'Receive', undefined],
		['the save finished first', 'completed', {}, 'Received', undefined],
		[
			'some were saved',
			'cancelled',
			part,
			'Stopped',
			'2 of 3 saved · 1 cancelled',
		],
	] as const)(
		'shows a cancel as requested until it ends: %s',
		async (_, kind, results, title, kept) => {
			const { publish, cancelTransfer } = await opened(running({ done: 1 }))
			fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
			await settle()
			fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
			expect(cancelTransfer).toHaveBeenCalledOnce()
			expect(row(/Cancellation requested/)).not.toBeNull()
			expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(
				'Receiving'
			)
			publish({ outcome: { kind }, results })
			await settle()
			expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(title)
			if (kept) expect(screen.getByText(kept)).not.toBeNull()
		}
	)

	it('leaves a receive from a contact to its own sheet', async () => {
		await opened(running({ recipients: [{ kind: 'contact', id: 'sam' }] }))
		expect(screen.queryByText('Receiving')).toBeNull()
	})
})
