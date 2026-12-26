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
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { withActivity } from '@/lib/activity-fixture'
import { WaitingToSend } from './WaitingToSend'

const platform = vi.hoisted(() => ({ mobile: false }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	get IS_MOBILE() {
		return platform.mobile
	},
}))

const contact = (id: string, more: object = {}) => ({
	id,
	name: id,
	kind: 'person',
	blocked: false,
	pairedAtMs: 0,
	online: false,
	devices: [],
	person: id,
	others: [],
	reach: [id],
	handTo: false,
	...more,
})
const entry = (id: string, state: object, more: object = {}) => ({
	id,
	contact: 'Sara',
	items: [{ name: `${id}.txt`, size: 1 }],
	createdAtMs: 0,
	state,
	note: null,
	wake: 'none',
	...more,
})

async function waiting(
	entries: object[],
	contacts: object[] = [],
	at = '/history'
) {
	const listeners: ((event: object) => void)[] = []
	const client = {
		onEvent: (listener: (event: object) => void) => {
			listeners.push(listener)
			return () => {}
		},
		setContacts: (data: object[]) => {
			for (const tell of listeners) tell({ kind: 'contacts', data })
		},
		listOutbox: async () => entries,
		listContacts: async () =>
			contacts.some((c) => (c as { id: string }).id === 'Sara')
				? contacts
				: [contact('Sara'), ...contacts],
		getSettings: async () => ({}),
		cancelOutbox: vi.fn(async () => {}),
		keepOutbox: vi.fn(async () => {}),
		handToHolder: vi.fn(async () => {}),
		turnOnHolding: vi.fn(async () => {}),
	}
	render(
		<MemoryRouter initialEntries={[at]}>
			<CoreProvider client={withActivity(client) as unknown as WaftClient}>
				<WaitingToSend />
			</CoreProvider>
		</MemoryRouter>
	)
	await act(async () => {})
	return client
}

describe("History's Waiting to send", () => {
	afterEach(cleanup)
	const desk = contact('Desktop', { kind: 'myDevice', holds: true })
	const held = (copies: object[] = []) => ({
		kind: 'held',
		holder: 'Desktop',
		holderName: 'Desktop',
		root: 'r',
		copies,
	})

	it('shows nothing while nothing waits', async () => {
		await waiting([])
		expect(
			screen.queryByRole('heading', { name: 'Waiting to send' })
		).toBeNull()
	})

	it('comes into view when opened from an old /outbox link', async () => {
		const scroll = vi.fn()
		Element.prototype.scrollIntoView = scroll
		await waiting([entry('a', { kind: 'queued' })], [], '/history#waiting')
		expect(scroll).toHaveBeenCalledTimes(1)
	})

	it('shows a waking send with its title and who it is for', async () => {
		await waiting([entry('a', { kind: 'queued' }, { wake: 'waking' })])
		expect(
			screen.getByRole('heading', { name: 'Waiting to send' })
		).toBeTruthy()
		expect(screen.getByText('a.txt')).toBeTruthy()
		expect(screen.getByText('Waking Sara’s phone…')).toBeTruthy()
	})

	it('shows how far a copy to my desktop has got', async () => {
		await waiting(
			[
				entry('a', {
					kind: 'copying',
					holder: 'Desktop',
					holderName: 'Desktop',
					done: 42,
					total: 100,
				}),
			],
			[desk]
		)
		expect(screen.getByText('Copying to Desktop… 42%')).toBeTruthy()
		expect(screen.getByLabelText('Sara: 42%')).toBeTruthy()
	})

	it('names the holder of a held send', async () => {
		await waiting([entry('a', held())], [desk])
		expect(
			screen.getByText('Held on Desktop · you can close Waft')
		).toBeTruthy()
	})

	it('names both of my holders when a second keeps a copy', async () => {
		await waiting(
			[entry('a', held([{ holder: 'Laptop', holderName: 'Laptop' }]))],
			[desk]
		)
		expect(
			screen.getByText('Held on Desktop and Laptop · you can close Waft')
		).toBeTruthy()
		fireEvent.click(screen.getByText('a.txt'))
		expect(
			screen.getByText(
				"Sara hasn't got it yet. Discard and Desktop and Laptop delete their copies, also if they're offline now."
			)
		).toBeTruthy()
	})

	it('says what the core noted about a send my desktop holds', async () => {
		const note = 'Held on Desktop · Desktop keeps waking Sara'
		await waiting([entry('a', held(), { note })], [desk])
		expect(screen.getByText(note)).toBeTruthy()
	})

	it('offers Keep trying on a send that waited a week', async () => {
		const client = await waiting([entry('a', { kind: 'stale' })])
		expect(screen.getByText('Waited a week. Still send?')).toBeTruthy()
		fireEvent.click(screen.getByRole('button', { name: 'Keep trying' }))
		expect(client.keepOutbox).toHaveBeenCalledWith('a')
	})

	it('says the files are gone, and offers no try that cannot work', async () => {
		await waiting([entry('a', { kind: 'stale' }, { filesGone: true })])
		expect(screen.queryByRole('button', { name: 'Keep trying' })).toBeNull()
		fireEvent.click(screen.getByText(/^The file was moved or deleted/))
		expect(screen.queryByRole('button', { name: 'Keep trying' })).toBeNull()
		expect(
			screen.getByText(/send the files again from where they are now/)
		).toBeTruthy()
	})

	it('draws where a held send is in its sheet, and marks that stop (#835)', async () => {
		await waiting([entry('a', held())], [desk])
		fireEvent.click(screen.getByText('a.txt'))
		const route = within(screen.getByRole('list', { name: 'Route of a.txt' }))
		const stops = route.getAllByRole('listitem')
		expect(stops.map((s) => s.textContent)).toEqual([
			expect.stringMatching(/This device.*Sent/),
			expect.stringMatching(/Desktop.*Holding it/),
			expect.stringMatching(/Sara.*Not yet/),
		])
		expect(stops.map((s) => s.getAttribute('aria-current'))).toEqual([
			null,
			'step',
			null,
		])
		// The picture says where it is; the words only what it can't.
		const sheet = within(screen.getByRole('dialog'))
		expect(sheet.getByText('You can close Waft.')).toBeTruthy()
		expect(sheet.queryByText(/Held on Desktop/)).toBeNull()
	})

	it('keeps the status under the route when the picture cannot say it', async () => {
		await waiting([entry('a', { kind: 'stale' })])
		fireEvent.click(screen.getByText('a.txt'))
		const sheet = within(screen.getByRole('dialog'))
		expect(sheet.getByText('Stopped')).toBeTruthy()
		expect(sheet.getByText('Waited a week. Still send?')).toBeTruthy()
	})

	it('discards a send from its sheet, saying what that does first', async () => {
		const client = await waiting([entry('a', { kind: 'queued' })])
		fireEvent.click(screen.getByText('a.txt'))
		expect(
			screen.getByText("Sara hasn't got it yet. Discard and it won't be sent.")
		).toBeTruthy()
		fireEvent.click(screen.getByRole('button', { name: 'Discard' }))
		expect(client.cancelOutbox).toHaveBeenCalledWith('a')
	})

	// #571: none of my devices holds, but this desktop could.
	describe('on a phone with an idle desktop', () => {
		beforeEach(() => {
			platform.mobile = true
		})
		afterEach(() => {
			platform.mobile = false
		})
		const idle = { ...desk, holds: false, canHold: true, online: true }
		const sara = contact('Sara', { seals: true })
		const queued = [entry('a', { kind: 'queued' })]
		const offer = () =>
			screen.queryByRole('button', { name: /^Let Desktop hold it/ })

		it('turns holding on there, then hands every waiting send over', async () => {
			const client = await waiting(
				[...queued, entry('b', { kind: 'queued' })],
				[sara, idle]
			)
			expect(screen.getByText(/It will hold your later sends too/)).toBeTruthy()
			await act(async () => fireEvent.click(offer() as HTMLElement))
			expect(client.turnOnHolding).toHaveBeenCalledWith('Desktop')
			expect(client.handToHolder.mock.calls).toEqual([
				[{ kind: 'queued', id: 'a' }],
				[{ kind: 'queued', id: 'b' }],
			])
		})

		it('says why it could not, and hands nothing over', async () => {
			const client = await waiting(queued, [sara, idle])
			client.turnOnHolding.mockRejectedValueOnce(new Error('No room there'))
			await act(async () => fireEvent.click(offer() as HTMLElement))
			expect(screen.getByRole('alert').textContent).toContain('No room there')
			expect(client.handToHolder).not.toHaveBeenCalled()

			// Trying again clears the old reason.
			await act(async () => fireEvent.click(offer() as HTMLElement))
			expect(screen.queryByRole('alert')).toBeNull()
			expect(client.handToHolder).toHaveBeenCalledTimes(1)
		})

		it('takes the reason away with the offer', async () => {
			const client = await waiting(queued, [sara, idle])
			client.turnOnHolding.mockRejectedValueOnce(new Error('No room there'))
			await act(async () => fireEvent.click(offer() as HTMLElement))
			await act(async () =>
				client.setContacts([sara, { ...idle, online: false }])
			)
			expect(offer()).toBeNull()
			await act(async () => client.setContacts([sara, idle]))
			expect(offer()).not.toBeNull()
			expect(screen.queryByRole('alert')).toBeNull()
		})

		it.each<[string, object[]]>([
			['the desktop is offline', [sara, { ...idle, online: false }]],
			['the desktop is on an older Waft', [sara, { ...idle, canHold: false }]],
			['another of my devices holds', [sara, idle, { ...desk, id: 'Laptop' }]],
			['the desktop is a contact’s', [sara, { ...idle, kind: 'person' }]],
			['the recipient is on an older Waft', [contact('Sara'), idle]],
			['it is for that desktop', [{ ...idle, id: 'Sara', seals: true }]],
		])('offers nothing when %s', async (_, contacts) => {
			await waiting(queued, contacts)
			expect(offer()).toBeNull()
		})

		it('offers nothing on a computer', async () => {
			platform.mobile = false
			await waiting(queued, [sara, idle])
			expect(offer()).toBeNull()
		})
	})

	it('hands a queued send to my desktop from its card', async () => {
		// Online, so the core says "Hand to …" gives sends to it.
		const online = { ...desk, online: true, handTo: true }
		const client = await waiting([entry('a', { kind: 'queued' })], [online])
		fireEvent.click(
			screen.getByRole('button', { name: 'Hand the send for Sara to Desktop' })
		)
		expect(client.handToHolder).toHaveBeenCalledWith({
			kind: 'queued',
			id: 'a',
		})
	})

	it('leaves out a copy kept beside a direct offer', async () => {
		await waiting([
			entry('beside', held(), { alongside: 't1' }),
			entry('queued', { kind: 'queued' }),
		])
		expect(screen.queryByText('beside.txt')).toBeNull()
		expect(screen.getByText('queued.txt')).toBeTruthy()
	})

	it('shows no section when only a copy beside a direct offer waits', async () => {
		await waiting([entry('beside', held(), { alongside: 't1' })])
		expect(
			screen.queryByRole('heading', { name: 'Waiting to send' })
		).toBeNull()
	})

	// Sara's phone and her other device: the core says whether a send to
	// the phone may go to it too (`Contact.reach`).
	const pair = (holds: boolean) => [
		contact('Sara', {
			deviceKind: 'phone',
			person: 'PC',
			reach: holds ? ['Sara'] : ['Sara', 'PC'],
		}),
		contact('PC', { holds, person: 'PC', reach: ['PC', 'Sara'] }),
	]
	const unanswered = [entry('a', { kind: 'queued' }, { wake: 'noAnswer' })]

	it('with another device to go to, says so instead of warning', async () => {
		await waiting(unanswered, pair(false))
		expect(
			screen.getByText(/Sends to the first of Sara’s devices that comes online/)
		).toBeTruthy()
	})

	it('does not count a device that only holds for her as one to go to', async () => {
		await waiting(unanswered, pair(true))
		expect(screen.getByText(/Sara’s phone didn’t answer/)).toBeTruthy()
	})
})
