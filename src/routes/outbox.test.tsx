import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { FILES_GONE } from '@/components/sections/HandToHolder'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { OutboxPage } from './outbox'

const contact = (id: string, more: object = {}) => ({
	id,
	name: id,
	kind: 'person',
	blocked: false,
	pairedAtMs: 0,
	online: false,
	devices: [],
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

async function outbox(entries: object[], contacts: object[] = []) {
	const client = {
		onEvent: () => () => {},
		listOutbox: async () => entries,
		listContacts: async () =>
			contacts.some((c) => (c as { id: string }).id === 'Sara')
				? contacts
				: [contact('Sara'), ...contacts],
		getSettings: async () => ({}),
	} as unknown as WaftClient
	render(
		<MemoryRouter>
			<CoreProvider client={client}>
				<OutboxPage />
			</CoreProvider>
		</MemoryRouter>
	)
	await act(async () => {})
}

describe('the Outbox', () => {
	afterEach(cleanup)
	const desk = contact('Desktop', { kind: 'myDevice', holds: true })
	const held = (copies: object[] = []) => ({
		kind: 'held',
		holder: 'Desktop',
		holderName: 'Desktop',
		root: 'r',
		copies,
	})

	it('names both of my holders when a second keeps a copy', async () => {
		await outbox(
			[entry('a', held([{ holder: 'Laptop', holderName: 'Laptop' }]))],
			[desk]
		)
		expect(
			screen.getByText(/Held on Desktop and Laptop · you can close Waft$/)
		).toBeTruthy()
	})

	it('says what the core noted about a send my desktop holds', async () => {
		const note = 'Held on Desktop · Desktop keeps waking Sara'
		await outbox([entry('a', held(), { note })], [desk])
		expect(screen.getByText(new RegExp(`· ${note}$`))).toBeTruthy()
	})

	it('says the files are gone, and offers no try that cannot work', async () => {
		await outbox([entry('a', { kind: 'stale' }, { note: FILES_GONE })])
		fireEvent.click(screen.getByText(new RegExp(`· ${FILES_GONE}$`)))
		expect(screen.queryByRole('button', { name: 'Keep trying' })).toBeNull()
		expect(
			screen.getByText(/send the files again from where they are now/)
		).toBeTruthy()
	})

	it('leaves out a copy kept beside a direct offer', async () => {
		await outbox([
			entry('beside', held(), { alongside: 't1' }),
			entry('queued', { kind: 'queued' }),
		])
		expect(screen.queryByText(/beside\.txt/)).toBeNull()
		expect(screen.getByText(/queued\.txt/)).toBeTruthy()
	})

	// Sara's phone and her other device, each listing the other.
	const pair = (holds: boolean) => [
		contact('Sara', {
			deviceKind: 'phone',
			devices: [{ id: 'PC', name: 'PC', deviceKind: 'computer', holds }],
		}),
		contact('PC', {
			holds,
			devices: [
				{ id: 'Sara', name: 'Sara', deviceKind: 'phone', holds: false },
			],
		}),
	]
	const unanswered = [entry('a', { kind: 'queued' }, { wake: 'noAnswer' })]

	it('with another device to go to, says so instead of warning', async () => {
		await outbox(unanswered, pair(false))
		expect(
			screen.getByText(/Sends to the first of Sara’s devices that comes online/)
		).toBeTruthy()
	})

	it('does not count a device that only holds for her as one to go to', async () => {
		await outbox(unanswered, pair(true))
		expect(screen.getByText(/Sara’s phone didn’t answer/)).toBeTruthy()
	})
})
