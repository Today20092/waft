import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	within,
} from '@testing-library/react'
import {
	Link,
	MemoryRouter,
	Route as Path,
	Routes,
	useLocation,
} from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ExternalLinks } from '@/components/sections/ExternalLinks'
import { SenderProvider } from '@/components/sender/SenderProvider'
import { type WaftClient, WaftError } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type {
	CoreEvent,
	HistoryEntry,
	Recipient,
	Route,
	TransferOutcome,
	TransferStatus,
} from '@/core/types'
import { placedFrom, withActivity } from '@/lib/activity-fixture'
import { HistoryPage } from './history'

const sam = { kind: 'contact', id: 'sam' } as const
const ana = { kind: 'contact', id: 'ana' } as const

/** One send that ended with `outcome`. */
const row = (
	id: string,
	outcome: TransferOutcome,
	route: Route | null = null,
	more: Partial<HistoryEntry> = {}
): HistoryEntry => ({
	id,
	direction: 'send',
	items: [{ name: `${id}.txt`, size: 1 }],
	recipients: [sam],
	route,
	outcome,
	startedAtMs: 0,
	finishedAtMs: 0,
	sources: [],
	savedTo: null,
	peerName: null,
	missed: [],
	sendAgainTo: [sam],
	unverified: false,
	alreadyHere: false,
	results: {},
	queued: [],
	retries: { to: [], running: [], rows: [] },
	needsAttention: false,
	next: {},
	standsFor: [id],
	...more,
})

const contact = (id: string, name: string, online = true) => ({
	id,
	name,
	kind: 'person',
	blocked: false,
	pairedAtMs: 0,
	online,
})

/** The Send screen's place: shows what History handed it. */
function SendProbe() {
	return (
		<>
			<output>{JSON.stringify(useLocation().state)}</output>
			<Link to="/history">Back to it</Link>
		</>
	)
}

async function showing(
	rows: HistoryEntry[],
	shell: Partial<WaftClient> = {},
	state?: unknown
) {
	const client = {
		onEvent: () => () => {},
		onExternalLink: () => () => {},
		onExternalItems: () => () => {},
		takeExternalItems: async () => [],
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		listHistory: async () => rows,
		listContacts: async () => [contact('sam', 'Sam'), contact('ana', 'Ana')],
		listNearby: async () => [],
		listOutbox: async () => [],
		listTransfers: async () => [],
		getSettings: async () => ({}),
		holding: async () => ({ available: false, items: [] }),
		...shell,
	} as unknown as WaftClient
	render(
		<MemoryRouter initialEntries={[{ pathname: '/history', state }]}>
			<CoreProvider client={withActivity(client)}>
				<TransfersProvider>
					<SenderProvider>
						<ExternalLinks>
							<Routes>
								<Path path="/history" element={<HistoryPage />} />
								<Path path="/" element={<SendProbe />} />
							</Routes>
						</ExternalLinks>
					</SenderProvider>
				</TransfersProvider>
			</CoreProvider>
		</MemoryRouter>
	)
	await act(async () => {})
}

const status = (title: string) =>
	screen.getByText(title).closest('button, [role="button"], li')?.textContent

describe('History rows', () => {
	afterEach(cleanup)

	async function withOldFileOpen() {
		let tap!: Parameters<WaftClient['onExternalLink']>[0]
		await showing(
			['old', 'new'].map((id) => row(id, { kind: 'completed' })),
			{
				onExternalLink: (listener) => {
					tap = listener
					return () => {}
				},
			},
			{ row: 'old' }
		)
		expect(screen.getByRole('dialog').textContent).toContain('old.txt')
		return tap
	}

	it('closes old.txt before acknowledging a progress tap', async () => {
		const tap = await withOldFileOpen()
		const rendered = vi.fn(() =>
			expect(screen.queryByRole('dialog')).toBeNull()
		)
		await act(async () => tap('waft://history', rendered))
		expect(rendered).toHaveBeenCalledOnce()
		expect(screen.queryByRole('dialog')).toBeNull()
	})

	it('shows the replacement row before acknowledging a result tap', async () => {
		const tap = await withOldFileOpen()
		const rendered = vi.fn(() =>
			expect(screen.getByRole('dialog').textContent).toContain('new.txt')
		)
		await act(async () => tap('waft://history#new', rendered))
		expect(rendered).toHaveBeenCalledOnce()
	})

	it('opens the row a notification was about', async () => {
		const rows = ['one', 'two'].map((id) => row(id, { kind: 'completed' }))
		await showing(rows, {}, { row: 'two' })
		const sheet = screen.getByRole('dialog')
		expect(sheet.textContent).toContain('two.txt')
		expect(sheet.textContent).not.toContain('one.txt')
	})

	it('reads how each send ended from its typed outcome', async () => {
		await showing([
			row('direct-no', { kind: 'declined' }),
			row('held-no', { kind: 'declined' }, 'held'),
			row('held-yes', { kind: 'completed' }, 'held'),
			row('held-late', { kind: 'heldExpired' }, 'held'),
			row('held-gone', { kind: 'heldRemoved' }, 'held'),
			row('held-word', { kind: 'completed' }, 'held', { unverified: true }),
			row('same', { kind: 'completed' }, null, {
				direction: 'receive',
				alreadyHere: true,
			}),
		])
		expect(status('direct-no.txt')).toMatch(/Declined/)
		expect(status('held-no.txt')).toMatch(/Declined/)
		expect(status('held-yes.txt')).toMatch(/Delivered/)
		expect(status('held-late.txt')).toMatch(/Expired: not delivered/)
		expect(status('held-gone.txt')).toMatch(
			/Not delivered: the holder removed it/
		)
		// An older recipient signed no receipt: the holder's word (#321).
		expect(status('held-word.txt')).toMatch(/Delivered, the holder says/)
		// Every file was already there, byte for byte (#400).
		expect(status('same.txt')).toMatch(/Already on this device$/)
		// Each status is its own row's.
		expect(status('held-yes.txt')).not.toMatch(/Failed|Declined|Expired/)
	})

	it('shows sends waiting to go above past days, without leaving History', async () => {
		await showing([row('old', { kind: 'completed' })], {
			listContacts: async () => [contact('ana', 'Ana', false)],
			listOutbox: async () => [
				{
					id: 'o1',
					contact: 'ana',
					items: [{ name: 'later.txt', size: 1 }],
					createdAtMs: 0,
					state: { kind: 'queued' },
					note: null,
					wake: 'none',
				},
			],
		} as Partial<WaftClient>)
		const waiting = screen.getByRole('region', { name: 'Waiting to send' })
		expect(waiting.textContent).toMatch(
			/later\.txt.*Sends when Ana is back online/
		)
		expect(waiting.textContent).toMatch(/1 send waits on this device/)
		expect(
			waiting.compareDocumentPosition(screen.getByText('old.txt')) &
				Node.DOCUMENT_POSITION_FOLLOWING
		).toBeTruthy()
	})

	it('says what each recipient of a send got (#584)', async () => {
		const mixed = row('two', { kind: 'completed' }, null, {
			recipients: [sam, ana] as Recipient[],
			results: {
				'contact:sam': { delivery: 'delivered', items: null },
				'contact:ana': {
					delivery: 'partial',
					items: {
						total: 10,
						delivered: 7,
						skipped: 2,
						failed: 1,
						unconfirmed: 0,
						cancelled: 0,
					},
				},
			},
		})
		await showing([mixed])
		expect(
			screen.getByText('1 of 2 delivered · 1 delivered in part')
		).toBeTruthy()
		fireEvent.click(screen.getByRole('button', { name: 'two.txt' }))
		expect(await screen.findByText('Delivered')).toBeTruthy()
		expect(
			screen.getByText('7 of 10 delivered · 2 skipped · 1 failed')
		).toBeTruthy()
	})

	it('names the holder a recipient’s copy waits on, and whose word it is (#591)', async () => {
		const two = row('two', { kind: 'completed' }, null, {
			recipients: [sam, ana] as Recipient[],
			results: {
				'contact:sam': { delivery: 'holderSays', items: null },
				'contact:ana': { delivery: 'held', items: null },
			},
			queued: [[ana, 'o1']],
		})
		const state = { kind: 'held', holder: 'pc', holderName: 'Lee’s PC' }
		const entry = { id: 'o1', contact: 'ana', items: [], state }
		await showing([two], {
			listOutbox: async () => [entry],
		} as unknown as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'two.txt' }))
		const sheet = await screen.findByRole('dialog')
		expect(sheet.textContent).toMatch(
			/Held on Lee’s PC: delivers when Ana is online/
		)
		expect(sheet.textContent).toMatch(/hasn’t confirmed it/)
	})

	it('checks an unconfirmed delivery before it offers Send again (#589)', async () => {
		const answers = ['saving', 'unsupported']
		const checkDelivery = vi.fn(async () => answers.shift())
		await showing(
			[
				row('lost', { kind: 'failed', error: { kind: 'unconfirmed' } }, null, {
					missed: [sam],
					results: { 'contact:sam': { delivery: 'unconfirmed', items: null } },
					next: { 'contact:sam': 'check' },
					needsAttention: true,
					sources: [
						{
							name: 'lost.txt',
							size: 1,
							source: { kind: 'path', path: 'lost.txt' },
						},
					] as HistoryEntry['sources'],
				}),
			],
			{ checkDelivery } as never
		)
		const check = () =>
			fireEvent.click(
				screen.getByRole('button', { name: 'Check delivery with Sam' })
			)
		check()
		expect(checkDelivery).toHaveBeenCalledWith('lost', sam)
		await act(async () => {})
		// Still saving: ask again later, don't send.
		expect(status('lost.txt')).toMatch(/still saving it/)
		check()
		expect(
			await screen.findByRole('button', { name: 'Send again to Sam' })
		).toBeTruthy()
		expect(status('lost.txt')).toMatch(/can't answer.*second copy/)
	})

	it("sends again to the core's default, named on the row", async () => {
		const resend = vi.fn(async () => ({
			transfer: 't2',
			queued: [],
			missing: [],
		}))
		const missedByAna = row('two', { kind: 'completed' }, null, {
			recipients: [sam, ana] as Recipient[],
			missed: [ana],
			sendAgainTo: [ana],
			next: { 'contact:ana': 'sendAgain' },
			needsAttention: true,
			sources: [
				{ name: 'two.txt', size: 1, source: { kind: 'path', path: 'two.txt' } },
			] as HistoryEntry['sources'],
		})
		await showing([missedByAna], { resend } as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'Send again to Ana' }))
		expect(resend).toHaveBeenCalledWith('two', [ana])
	})

	const people = ['sam', 'ana', 'leo', 'kim', 'noa'].map(
		(id): Recipient => ({ kind: 'contact', id })
	)
	/** One of each end: only Ana and Leo are Retry failed's. */
	const mixed = (more: Partial<HistoryEntry> = {}) =>
		row('mix', { kind: 'completed' }, null, {
			recipients: people,
			results: Object.fromEntries(
				['delivered', 'failed', 'failed', 'unconfirmed', 'declined'].map(
					(delivery, i) => [
						`contact:${['sam', 'ana', 'leo', 'kim', 'noa'][i]}`,
						{ delivery, items: null },
					]
				)
			) as HistoryEntry['results'],
			missed: people.slice(1),
			sendAgainTo: people.slice(1),
			retries: { to: people.slice(1, 3), running: [], rows: [] },
			next: {
				'contact:ana': 'retryFailed',
				'contact:leo': 'retryFailed',
				'contact:kim': 'check',
				'contact:noa': 'sendAgain',
			},
			sources: [
				{ name: 'mix.txt', size: 1, source: { kind: 'path', path: 'mix.txt' } },
			] as HistoryEntry['sources'],
			needsAttention: true,
			...more,
		})
	const named = {
		listContacts: async () =>
			['Sam', 'Ana', 'Leo', 'Kim', 'Noa'].map((n) =>
				contact(n.toLowerCase(), n)
			),
	}

	it('retries only those it failed for, and keeps the rest one by one (#593)', async () => {
		const retryFailed = vi.fn(async () => [])
		const resend = vi.fn(async () => ({
			transfer: 't2',
			queued: [],
			missing: [],
		}))
		await showing([mixed()], { ...named, retryFailed, resend } as never)
		// No Send again for several at once: it would go to those who said no.
		expect(screen.queryByRole('button', { name: /^Send again/ })).toBeNull()
		expect(
			screen.getByRole('button', { name: 'Check delivery with Kim' })
		).toBeTruthy()
		const retry = screen.getByRole('button', {
			name: 'Retry failed for 2 devices',
		})
		fireEvent.click(retry)
		// The second tap finds no button while the first is being asked.
		expect(
			screen.queryByRole('button', { name: 'Retry failed for 2 devices' })
		).toBeNull()
		await act(async () => {})
		expect(retryFailed).toHaveBeenCalledExactlyOnceWith('mix', [ana, people[2]])

		fireEvent.click(screen.getByRole('button', { name: 'mix.txt' }))
		const sheet = within(await screen.findByRole('dialog'))
		const offered = sheet
			.getAllByRole('listitem')
			.map((li) => li.querySelector('button')?.getAttribute('aria-label'))
		expect(offered).toEqual([
			undefined,
			'Retry failed for Ana',
			'Retry failed for Leo',
			'Check delivery with Kim',
			'Send again to Noa',
		])
		fireEvent.click(sheet.getByRole('button', { name: 'Send again to Noa' }))
		expect(resend).toHaveBeenCalledWith('mix', [people[4]])
		await act(async () => {})
	})

	it('picks changed files again for only those it failed for (#593)', async () => {
		const retryFailed = vi.fn(async () => {
			throw new WaftError({ kind: 'filesChanged' })
		})
		const pickFiles = vi.fn(async () => [{ name: 'new.txt', size: 1 }])
		await showing([mixed()], { ...named, retryFailed, pickFiles } as never)
		fireEvent.click(
			screen.getByRole('button', { name: 'Retry failed for 2 devices' })
		)
		await act(async () => {})
		expect(status('mix.txt')).toMatch(/files changed/)
		fireEvent.click(
			screen.getByRole('button', { name: 'Pick the files again for 2 devices' })
		)
		await act(async () => {})
		expect(screen.getByRole('status').textContent).toBe(
			'{"sendTo":["ana","leo"]}'
		)
	})

	it('warns of second copies when only all of it can go again (#593)', async () => {
		const resend = vi.fn(async () => ({
			transfer: 't2',
			queued: [],
			missing: [],
		}))
		const part = mixed({
			recipients: [ana],
			results: {
				'contact:ana': {
					delivery: 'partial',
					items: {
						total: 10,
						delivered: 7,
						skipped: 2,
						failed: 1,
						unconfirmed: 0,
						cancelled: 0,
					},
				},
			},
			missed: [ana],
			retries: { to: [], running: [], rows: [] },
			next: { 'contact:ana': 'sendAgain' },
		})
		await showing([part], { resend } as never)
		fireEvent.click(screen.getByRole('button', { name: 'Send again to Ana' }))
		const sheet = await screen.findByRole('dialog')
		expect(sheet.textContent).toMatch(/Ana may already have .* second copies/)
		expect(resend).not.toHaveBeenCalled()
		fireEvent.click(within(sheet).getByRole('button', { name: 'Send again' }))
		expect(resend).toHaveBeenCalledWith('mix', [ana])
		await act(async () => {})
	})

	it("opens the send's row from an attempt's notification (#593)", async () => {
		// The core says which row an attempt's id leads to.
		const sent = mixed({
			retries: { to: [], running: [], rows: ['t2'] },
			standsFor: ['mix', 't2'],
		})
		const attempt = row('t2', { kind: 'completed' }, null, {
			results: { 'contact:ana': { delivery: 'delivered', items: null } },
			standsFor: [],
		})
		await showing([attempt, sent], named as never, { row: 't2' })
		const sheet = await screen.findByRole('dialog')
		expect(sheet.textContent).toMatch(/mix\.txt/)
	})

	it('picks the files again and opens Send with the same people chosen', async () => {
		const resend = vi.fn(async () => {
			throw new WaftError({ kind: 'filesGone' } as never)
		})
		const pickFiles = vi.fn(async () => [
			{
				name: 'new.txt',
				size: 1,
				files: null,
				source: { kind: 'path', path: 'new.txt' },
			},
		])
		const gone = row(
			'two',
			{ kind: 'failed', error: { kind: 'filesGone' } },
			null,
			{
				sendAgainTo: [ana],
				needsAttention: true,
				sources: [
					{
						name: 'two.txt',
						size: 1,
						source: { kind: 'path', path: 'two.txt' },
					},
				] as HistoryEntry['sources'],
			}
		)
		await showing([gone], { resend, pickFiles } as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'Send again to Ana' }))
		await act(async () => {})
		fireEvent.click(
			screen.getByRole('button', { name: 'Pick the files again for Ana' })
		)
		await act(async () => {})
		expect(pickFiles).toHaveBeenCalled()
		// "/" is the Send screen; there is no "/send" (#490).
		expect(screen.getByRole('status').textContent).toBe('{"sendTo":["ana"]}')
	})

	it('stops saying it waits once the core says a send again left the Outbox', async () => {
		const listeners = new Set<(e: CoreEvent) => void>()
		const emit = (data: object[], kind = 'outbox') =>
			act(() => {
				for (const l of listeners) l({ kind, data } as CoreEvent)
			})
		const resend = vi.fn(async () => ({
			transfer: null,
			queued: [{ id: 'o1' }],
			missing: [],
		}))
		const missedByAna = row(
			'two',
			{ kind: 'failed', error: { kind: 'network', reason: 'gone' } },
			null,
			{
				sendAgainTo: [ana],
				needsAttention: true,
				sources: [
					{
						name: 'two.txt',
						size: 1,
						source: { kind: 'path', path: 'two.txt' },
					},
				] as HistoryEntry['sources'],
			} as Partial<HistoryEntry>
		)
		await showing([missedByAna], {
			resend,
			onEvent: (l: (e: CoreEvent) => void) => {
				listeners.add(l)
				return () => listeners.delete(l)
			},
		} as unknown as Partial<WaftClient>)
		await act(async () =>
			fireEvent.click(screen.getByRole('button', { name: 'Send again to Ana' }))
		)
		expect(status('two.txt')).toMatch(/Sent again/)
		// A list from before it queued: still waiting.
		emit([])
		expect(status('two.txt')).toMatch(/Sent again/)
		emit([{ id: 'o1', contact: 'ana', items: [], state: { kind: 'queued' } }])
		expect(status('two.txt')).toMatch(/Sent again/)
		emit([])
		const left = {
			id: 'o1',
			to: ana,
			place: 'left',
			transfer: 'o1',
			outbox: 'o1',
		}
		emit([...placedFrom({ records: [missedByAna] }), left], 'activity')
		expect(status('two.txt')).not.toMatch(/Sent again/)
	})

	it('keeps following a live send again after its queued part leaves the Outbox', async () => {
		const listeners = new Set<(e: CoreEvent) => void>()
		const emit = (data: object[]) =>
			act(() => {
				for (const l of listeners) l({ kind: 'outbox', data } as CoreEvent)
			})
		const resend = vi.fn(async () => ({
			transfer: 't2',
			queued: [{ id: 'o1' }],
			missing: [],
		}))
		const missed = row(
			'two',
			{ kind: 'failed', error: { kind: 'network', reason: 'gone' } },
			null,
			{
				sendAgainTo: [sam, ana],
				needsAttention: true,
				sources: [
					{
						name: 'two.txt',
						size: 1,
						source: { kind: 'path', path: 'two.txt' },
					},
				] as HistoryEntry['sources'],
			} as Partial<HistoryEntry>
		)
		await showing([missed], {
			resend,
			onEvent: (l: (e: CoreEvent) => void) => {
				listeners.add(l)
				return () => listeners.delete(l)
			},
		} as unknown as Partial<WaftClient>)
		const again = () => screen.queryByRole('button', { name: /^Send again to/ })
		await act(async () => fireEvent.click(again()!))
		emit([{ id: 'o1', contact: 'ana', items: [], state: { kind: 'queued' } }])
		emit([])
		// The live transfer to Sam hasn't ended: no second Send again yet.
		expect(again()).toBeNull()
	})
})

/** A transfer the core is running. */
const running = (id: string, more: object = {}) => ({
	id,
	direction: 'receive',
	items: [{ name: `${id}.mov`, size: 100 }],
	recipients: [sam],
	done: 25,
	total: 100,
	states: {},
	results: {},
	progress: {},
	routes: {},
	route: null,
	link: null,
	linkExpiresAtMs: null,
	wormholeCode: null,
	outcome: null,
	...more,
})

/** A core whose events the test sends. */
const liveCore = () => {
	const listeners = new Set<(e: CoreEvent) => void>()
	return {
		onEvent: (l: (e: CoreEvent) => void) => {
			listeners.add(l)
			return () => void listeners.delete(l)
		},
		emit: (kind: string, data: unknown) =>
			act(() => {
				for (const l of listeners) l({ kind, data } as CoreEvent)
			}),
	}
}

const place = (name: string) => within(screen.getByRole('region', { name }))

describe('History’s places (#592)', () => {
	afterEach(cleanup)

	it('keeps the unpaired sender’s name while receiving a file', async () => {
		await showing([], {
			listNearby: async () => [
				{
					id: 'phone',
					name: 'Kitchen phone',
					app: 'waft',
					deviceKind: 'phone',
					photo: null,
					appName: null,
					overBluetooth: true,
				},
			],
			listTransfers: async () => [
				running('movie', {
					recipients: [{ kind: 'nearby', deviceId: 'phone' }],
				}),
			],
		} as unknown as Partial<WaftClient>)
		expect(place('In progress').getByText('Kitchen phone')).toBeTruthy()
	})

	it('shows one notice when nothing was ever sent', async () => {
		await showing([])
		expect(screen.getByText('Nothing sent or received yet')).toBeTruthy()
		expect(screen.queryByRole('region')).toBeNull()
	})

	it('says so where one of the three is empty', async () => {
		await showing([row('old', { kind: 'completed' })])
		expect(
			place('In progress').getByText('Nothing is being sent or received now.')
		).toBeTruthy()
		expect(
			place('Needs attention').getByText('Nothing needs you.')
		).toBeTruthy()
		expect(place('Completed').getByText('old.txt')).toBeTruthy()
	})

	it('puts a conflict, a stuck send and a failure under Needs attention, and asks nothing again', async () => {
		await showing(
			[row('bad', { kind: 'failed' } as never, null, { needsAttention: true })],
			{
				listTransfers: async () => [running('asks'), running('moves')],
				questions: async () => ({
					offers: [],
					pairRequests: [],
					conflicts: [{ transfer: 'asks', names: ['asks.mov'] }],
				}),
				listOutbox: async () => [
					{
						id: 'o1',
						contact: 'ana',
						items: [{ name: 'stuck.txt', size: 1 }],
						createdAtMs: 0,
						state: { kind: 'stale' },
						note: null,
						wake: 'none',
					},
				],
			} as unknown as Partial<WaftClient>
		)
		const needs = place('Needs attention')
		expect(needs.getByText('asks.mov')).toBeTruthy()
		expect(
			needs.getByText('Waiting for you: keep both or replace?')
		).toBeTruthy()
		expect(needs.getByText('stuck.txt')).toBeTruthy()
		expect(needs.getByRole('button', { name: 'Keep trying' })).toBeTruthy()
		expect(needs.getByText('bad.txt')).toBeTruthy()
		expect(place('In progress').getByText('moves.mov')).toBeTruthy()
		for (const name of ['asks.mov', 'moves.mov', 'stuck.txt', 'bad.txt'])
			expect(screen.getAllByText(name)).toHaveLength(1)
		// The prompt belongs to CorePrompts; History never opens one.
		expect(screen.queryByRole('dialog')).toBeNull()
		expect(screen.getAllByRole('status').map((s) => s.textContent)).toContain(
			'1 in progress, 3 need attention'
		)
	})

	it('moves a row to Completed through the core, and keeps the keyboard’s place', async () => {
		const { onEvent, emit } = liveCore()
		const bad = row('bad', { kind: 'failed' } as never, null, {
			needsAttention: true,
		})
		const dismissAttention = vi.fn(async () => {})
		await showing([bad], { onEvent, dismissAttention } as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'bad.txt' }))
		fireEvent.click(
			await screen.findByRole('button', { name: 'Move to Completed' })
		)
		expect(dismissAttention).toHaveBeenCalledExactlyOnceWith('bad')
		emit('history', [{ ...bad, needsAttention: false }])
		expect(place('Completed').getByText('bad.txt')).toBeTruthy()
		await vi.waitFor(() =>
			expect(document.activeElement?.textContent).toBe('Needs attention')
		)
	})

	it('sets a failed send aside from its row, and asks nothing of it under Completed (#833)', async () => {
		const { onEvent, emit } = liveCore()
		const bad = row('bad', { kind: 'failed' } as never, null, {
			needsAttention: true,
			retries: { to: [sam], running: [], rows: [] },
			next: { 'contact:sam': 'retryFailed' },
			sources: [
				{ name: 'bad.txt', size: 1, source: { kind: 'path', path: 'bad.txt' } },
			] as HistoryEntry['sources'],
		})
		const dismissAttention = vi.fn(async () => {})
		await showing([bad], { onEvent, dismissAttention } as Partial<WaftClient>)
		const retry = { name: 'Retry failed for Sam' }
		expect(place('Needs attention').getByRole('button', retry)).toBeTruthy()
		fireEvent.click(
			screen.getByRole('button', { name: 'Move bad.txt to Completed' })
		)
		expect(dismissAttention).toHaveBeenCalledExactlyOnceWith('bad')
		emit('history', [{ ...bad, needsAttention: false }])
		const done = place('Completed')
		expect(done.getByText('bad.txt')).toBeTruthy()
		expect(done.queryByRole('button', retry)).toBeNull()
		expect(done.queryByRole('button', { name: /to Completed/ })).toBeNull()
		// Its sheet still offers it.
		fireEvent.click(done.getByRole('button', { name: 'bad.txt' }))
		const sheet = within(await screen.findByRole('dialog'))
		expect(sheet.getByRole('button', { name: 'Retry failed' })).toBeTruthy()
	})

	it('removes a failed send for good from its sheet (#854)', async () => {
		const { onEvent, emit } = liveCore()
		const bad = row('bad', { kind: 'failed' } as never)
		const removeHistory = vi.fn(async () => {})
		await showing([bad, row('kept', { kind: 'completed' })], {
			onEvent,
			removeHistory,
		} as Partial<WaftClient>)
		fireEvent.click(place('Completed').getByRole('button', { name: 'bad.txt' }))
		fireEvent.click(
			await screen.findByRole('button', { name: 'Remove from History' })
		)
		expect(removeHistory).toHaveBeenCalledExactlyOnceWith('bad')
		emit('history', [row('kept', { kind: 'completed' })])
		// The row fades out first.
		await vi.waitFor(() => expect(screen.queryByText('bad.txt')).toBeNull())
		expect(place('Completed').getByText('kept.txt')).toBeTruthy()
		await vi.waitFor(() =>
			expect(document.activeElement?.textContent).toBe('Completed')
		)
	})

	it('opens the right one of two transfers, and follows it to its end', async () => {
		const { onEvent, emit } = liveCore()
		const both = [running('one'), running('two')] as TransferStatus[]
		// The core says where each is; this test says it by hand.
		await showing([], {
			onEvent,
			listTransfers: async () => both,
			listActivity: async () => placedFrom({ transfers: both }),
		} as unknown as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'one.mov, Sam' }))
		const sheet = () => screen.getByRole('dialog').textContent
		expect(sheet()).toMatch(/Receiving from Sam.*one\.mov.*25%/)
		// Its record comes first, then the transfers: never shown twice. The
		// running row may still be fading out, inert, as its record arrives.
		const ended = row('one', { kind: 'completed' }, null, {
			direction: 'receive',
			items: [{ name: 'one.mov', size: 100 }],
		})
		emit('history', [ended])
		emit('activity', placedFrom({ transfers: both.slice(1), records: [ended] }))
		expect(sheet()).toMatch(/Received from Sam.*one\.mov.*Done/)
		const listed = () =>
			screen
				.getAllByText('one.mov')
				.filter((el) => !el.closest('[role="dialog"], [inert]'))
		expect(listed()).toHaveLength(1)
		emit('transfers', [{ ...both[0], outcome: { kind: 'completed' } }, both[1]])
		expect(listed()).toHaveLength(1)
	})

	it('opens the running transfer from its progress notification', async () => {
		await showing(
			[],
			{
				listTransfers: async () => [running('one')],
			} as unknown as Partial<WaftClient>,
			{ row: 'running' }
		)
		expect(screen.getByRole('dialog').textContent).toMatch(/one\.mov.*25%/)
	})

	it('waits for what a push announced, opens it, and says when nothing came', async () => {
		// Only these: a faked animation clock stays stuck for the tests after.
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
		try {
			const { onEvent, emit } = liveCore()
			await showing([], { onEvent } as Partial<WaftClient>, {
				row: 'running',
				waiting: 'yes',
			})
			expect(screen.getByText(/Connecting to get what/)).toBeTruthy()
			await act(async () => vi.advanceTimersByTime(120_000))
			expect(screen.getByText(/Nothing arrived yet/)).toBeTruthy()
			// Too late to open over whatever the person does by now.
			emit('transfers', [running('late')])
			expect(screen.queryByRole('dialog')).toBeNull()
		} finally {
			// jsdom draws frames with setTimeout: one left on the fake clock stops them for good.
			cleanup()
			vi.runAllTimers()
			vi.useRealTimers()
		}
	})

	it('lists an offer put off, and asks again from its row', async () => {
		await showing([], {
			questions: async () => ({
				offers: [
					{
						id: 'o1',
						from: 'sam',
						items: [{ name: 'beach.mp4', size: 2048 }],
						sender: null,
						insteadOf: null,
						dropFolder: null,
						declined: false,
					},
				],
				pairRequests: [],
				conflicts: [],
			}),
		} as unknown as Partial<WaftClient>)
		const needs = place('Needs attention')
		expect(needs.getByText('Waiting for your answer')).toBeTruthy()
		expect(needs.getByText(/From Sam/)).toBeTruthy()
		expect(screen.getAllByRole('status').map((s) => s.textContent)).toContain(
			'1 needs attention'
		)
	})

	it('shows the same places after leaving and coming back', async () => {
		const gone = row('gone', { kind: 'failed' } as never, null, {
			needsAttention: true,
			sources: [
				{ name: 'gone', size: 1, source: { kind: 'path', path: 'gone' } },
			] as HistoryEntry['sources'],
		})
		const { onEvent, emit } = liveCore()
		const resend = vi.fn(async () => {
			throw new WaftError({ kind: 'filesGone' } as never)
		})
		await showing([gone], {
			onEvent,
			resend,
			pickFiles: async () => [{ name: 'new.txt', size: 1 }],
			listTransfers: async () => [running('moves')],
		} as unknown as Partial<WaftClient>)
		fireEvent.click(screen.getByRole('button', { name: 'Send again to Sam' }))
		await act(async () => {})
		fireEvent.click(
			screen.getByRole('button', { name: /Pick the files again/ })
		)
		await act(async () => {})
		// On Send now: the transfer ends while History isn't there to see it.
		expect(screen.queryByRole('region')).toBeNull()
		emit('transfers', [running('moves', { outcome: { kind: 'completed' } })])
		emit('history', [
			row('moves', { kind: 'completed' }, null, { direction: 'receive' }),
			gone,
		])
		fireEvent.click(screen.getByRole('link', { name: 'Back to it' }))
		expect(place('Completed').getByText('moves.txt')).toBeTruthy()
		expect(place('Needs attention').getByText('gone.txt')).toBeTruthy()
		expect(
			place('In progress').getByText('Nothing is being sent or received now.')
		).toBeTruthy()
	})

	it('shows a long history a part at a time, moving on from the last row', async () => {
		await showing(
			Array.from({ length: 120 }, (_, i) => row(`f${i}`, { kind: 'completed' }))
		)
		const rows = () => place('Completed').getAllByRole('listitem')
		expect(rows()).toHaveLength(50)
		fireEvent.click(screen.getByRole('button', { name: 'Show older' }))
		expect(rows()).toHaveLength(100)
		await vi.waitFor(() =>
			expect(document.activeElement?.getAttribute('aria-label')).toBe('f50.txt')
		)
		fireEvent.click(screen.getByRole('button', { name: 'Show older' }))
		expect(rows()).toHaveLength(120)
		expect(screen.queryByRole('button', { name: 'Show older' })).toBeNull()
	})
})
