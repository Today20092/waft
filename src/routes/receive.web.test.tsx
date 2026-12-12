import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type { CoreEvent, TransferOutcome } from '@/core/types'
import { ReceivePage } from './receive'

// A browser tab opening a share link (#481).
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: false,
	IS_WEB: true,
	IS_ANDROID: false,
	IS_IOS: false,
}))
const download = vi.hoisted(() => ({ kept: '', saveAgain: vi.fn() }))
vi.mock('@/lib/browser-save', async (original) => ({
	...(await original<typeof import('@/lib/browser-save')>()),
	CAN_PICK_FOLDER: false,
	saveFolderName: async () => undefined,
	keptUntil: (id: string) =>
		id === download.kept ? Date.UTC(2026, 11, 12, 12) : undefined,
	saveAgain: download.saveAgain,
}))

const LINK = 'https://usewaft.app/receive#abc'
const settle = () => act(async () => {})
const anchor = (name: string) => screen.queryByRole('link', { name })

function open(link?: string, history: unknown[] = []) {
	const listeners = new Set<(event: CoreEvent) => void>()
	const receive = vi.fn(async () => 't1')
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		getSettings: async () => ({ downloadDir: { kind: 'default' } }),
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		listHistory: async () => history,
		listTransfers: async () => [],
		receive,
		cancelTransfer: async () => {},
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<TransfersProvider>
				<ToastProvider>
					<MemoryRouter
						initialEntries={[
							{ pathname: '/receive', state: link ? { link } : null },
						]}
					>
						<ReceivePage />
					</MemoryRouter>
				</ToastProvider>
			</TransfersProvider>
		</CoreProvider>
	)
	const emit = (done: number, outcome: TransferOutcome | null) =>
		act(() => {
			for (const listener of listeners)
				listener({
					kind: 'transfers',
					data: [
						{
							id: 't1',
							direction: 'receive',
							items: [{ name: 'a.txt', size: 10 }],
							recipients: [],
							done,
							total: 10,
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
				} as CoreEvent)
		})
	return { receive, emit }
}

describe('Receive in a browser', () => {
	afterEach(cleanup)

	it('welcomes a share link without showing its ticket, and explains the relay', async () => {
		open(LINK)
		await settle()
		expect(screen.getByText('Someone sent you files')).toBeTruthy()
		expect(screen.queryByRole('textbox')).toBeNull()
		expect(screen.queryByText(/abc/)).toBeNull()
		expect(screen.getByText('Browser downloads are slower')).toBeTruthy()
		expect(screen.getByText(/encrypted relay server/)).toBeTruthy()
		expect(screen.getByText('Get the Waft app')).toBeTruthy()
		const inApp = screen.getByRole('link', { name: 'Open in the Waft app' })
		expect(inApp.getAttribute('href')).toBe('waft://receive#abc')
	})

	it('keeps the paste box for a visit without a link', async () => {
		open()
		await settle()
		expect(screen.getByRole('textbox', { name: 'Link or code' })).toBeTruthy()
		expect(screen.getByText('Browser downloads are slower')).toBeTruthy()
		expect(anchor('Open in the Waft app')).toBeNull()
	})

	it('lets someone use a different link instead', async () => {
		open(LINK)
		await settle()
		fireEvent.click(
			screen.getByRole('button', { name: 'Use a different link' })
		)
		expect(screen.getByRole('textbox', { name: 'Link or code' })).toBeTruthy()
		expect(anchor('Open in the Waft app')).toBeNull()
	})

	it('says to keep the tab open while it downloads', async () => {
		const { emit } = open(LINK)
		await settle()
		fireEvent.click(screen.getByRole('button', { name: 'Receive' }))
		await settle()
		emit(4, null)
		expect(screen.getByText(/Keep this tab open/)).toBeTruthy()
		expect(screen.queryByText(/You can leave this screen/)).toBeNull()
		// Handing over to the app now would start the download again there.
		expect(anchor('Open in the Waft app')).toBeNull()
	})

	it('shows a finished download with the app offer', async () => {
		const { emit } = open(LINK)
		await settle()
		fireEvent.click(screen.getByRole('button', { name: 'Receive' }))
		await settle()
		emit(10, { kind: 'completed' })
		expect(screen.getByText('Received')).toBeTruthy()
		expect(screen.getByLabelText('Sender: 100%')).toBeTruthy()
		expect(screen.getByText('Get the Waft app')).toBeTruthy()
		expect(screen.queryByText(/Keep this tab open/)).toBeNull()
	})

	it('offers to save a finished download again, for a browser that blocked it', async () => {
		download.kept = 't1'
		try {
			const { emit } = open(LINK)
			await settle()
			fireEvent.click(screen.getByRole('button', { name: 'Receive' }))
			await settle()
			emit(10, { kind: 'completed' })
			fireEvent.click(screen.getByRole('button', { name: 'Save again' }))
			expect(download.saveAgain).toHaveBeenCalledExactlyOnceWith('t1')
			expect(screen.getByText(/asked your browser/)).toBeTruthy()
			expect(screen.getByText(/You can save again until/)).toBeTruthy()
		} finally {
			download.kept = ''
		}
	})

	it.each([
		['Photos', /Saved to “Photos”/],
		[null, /no longer keeps a copy/],
	])(
		'says where a receive went without a kept copy: %s',
		async (savedTo, says) => {
			const { emit } = open(LINK, [{ id: 't1', savedTo }])
			await settle()
			fireEvent.click(screen.getByRole('button', { name: 'Receive' }))
			await settle()
			emit(10, { kind: 'completed' })
			await settle()
			expect(screen.getByText(says)).toBeTruthy()
			expect(screen.queryByRole('button', { name: 'Save again' })).toBeNull()
		}
	)

	it('says why a download failed, without a full ring, and tries the same link again', async () => {
		const { emit, receive } = open(LINK)
		await settle()
		fireEvent.click(screen.getByRole('button', { name: 'Receive' }))
		await settle()
		emit(3, {
			kind: 'failed',
			error: { kind: 'platform', reason: 'the sender went away' },
		})
		expect(screen.getAllByText("Couldn't receive").length).toBeGreaterThan(0)
		expect(screen.getByText(/the sender went away/i)).toBeTruthy()
		expect(screen.queryByLabelText('Sender: 100%')).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
		await settle()
		expect(receive).toHaveBeenCalledTimes(2)
		expect(receive).toHaveBeenLastCalledWith(
			{ ticket: LINK },
			{ kind: 'browser' }
		)
	})
})
