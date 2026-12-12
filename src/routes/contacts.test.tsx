import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { Contact } from '@/core/types'
import { ContactDetailPage, ContactsPage } from './contacts'

const contact = (id: string, name: string, kind: 'myDevice' | 'person') => ({
	id,
	name,
	kind,
	blocked: false,
	pairedAtMs: 0,
	online: true,
})

async function openPeople(contacts: ReturnType<typeof contact>[]) {
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({ theme: 'system', accent: 'periwinkle' }),
		listContacts: async () => contacts,
		holding: async () => ({ available: false, items: [] }),
		myDevice: async () => ({ id: 'me', name: 'My laptop' }),
	} as unknown as WaftClient
	const onOpenMap = vi.fn()
	render(
		<CoreProvider client={client}>
			<ToastProvider>
				<MemoryRouter>
					<ContactsPage onOpenMap={onOpenMap} />
				</MemoryRouter>
			</ToastProvider>
		</CoreProvider>
	)
	await act(async () => {})
	return { onOpenMap }
}

async function openDetail(device: Partial<Contact>) {
	const client = {
		onEvent: () => () => {},
		listDropFolders: async () => [],
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<ToastProvider>
				<MemoryRouter>
					<ContactDetailPage
						device={
							{
								...contact('a', 'Old phone', 'myDevice'),
								acceptedDropFolders: [],
								online: false,
								lastSeenMs: 1,
								protocol: 0,
								appVersion: null,
								...device,
							} as Contact
						}
						onBack={() => {}}
					/>
				</MemoryRouter>
			</ToastProvider>
		</CoreProvider>
	)
	await act(async () => {})
}

afterEach(cleanup)

// #446: an own device on an older Waft gets a calm hint to update it.
describe('Older version hint', () => {
	const update = 'Update it for full holding and delivery receipts.'

	it('names the version of an older device of mine', async () => {
		await openDetail({ appVersion: '0.10.0' })
		expect(
			screen.getByText('Running an older version of Waft (0.10.0).')
		).not.toBeNull()
		expect(screen.getByText(update)).not.toBeNull()
	})

	it('drops the version when the device gave none', async () => {
		await openDetail({})
		expect(screen.getByText('Running an older version of Waft.')).not.toBeNull()
	})

	// The core sets lastSeenMs only on disconnect.
	it('counts a device online now as seen', async () => {
		await openDetail({ online: true, lastSeenMs: null })
		expect(screen.getByText(update)).not.toBeNull()
	})

	it.each<[string, Partial<Contact>]>([
		['an up-to-date device', { protocol: 1 }],
		['a device never seen', { lastSeenMs: null }],
		['a person', { kind: 'person' }],
	])('says nothing for %s', async (_, device) => {
		await openDetail(device)
		expect(screen.queryByText(update)).toBeNull()
	})
})

// ADR 0014: People lists My devices first, then contacts, and opens the map.
describe('People', () => {
	it('invites adding a device when there are none, and opens the map', async () => {
		const { onOpenMap } = await openPeople([contact('a', 'Sara', 'person')])

		expect(screen.getByRole('heading', { name: 'People' })).not.toBeNull()
		expect(screen.getByText(/Add your laptop or tablet/)).not.toBeNull()
		expect(screen.getByText('Sara')).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Map' }))
		expect(onOpenMap).toHaveBeenCalledOnce()
	})

	it('lists my devices before contacts', async () => {
		await openPeople([
			contact('a', 'Sara', 'person'),
			contact('b', 'My phone', 'myDevice'),
		])

		expect(screen.queryByText(/Add your laptop or tablet/)).toBeNull()
		const sections = screen.getAllByRole('heading', { level: 2 })
		expect(sections.map((h) => h.textContent)).toEqual([
			'My devices',
			'Contacts',
		])
	})
})
