import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { Contact } from '@/core/types'
import { PROTOCOL_VERSION } from '@/lib/format'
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

async function openDetail(
	device: Partial<Contact>,
	core: Partial<WaftClient> = {}
) {
	const client = {
		getSettings: async () => ({ sameFace: false }),
		onEvent: () => () => {},
		listDropFolders: async () => [],
		...core,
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
	const update = 'Update Waft on it to use every feature.'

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
		['an up-to-date device', { protocol: PROTOCOL_VERSION }],
		['a device never seen', { lastSeenMs: null }],
		['a person', { kind: 'person' }],
	])('says nothing for %s', async (_, device) => {
		await openDetail(device)
		expect(screen.queryByText(update)).toBeNull()
	})
})

// #576: a contact only Bluetooth reaches says so instead of when it was seen.
it('says a contact is nearby over Bluetooth, until it is online', async () => {
	const label = 'Nearby over Bluetooth'
	await openDetail({ overBluetooth: true })
	expect(screen.getByText(label)).not.toBeNull()
	cleanup()
	await openDetail({ overBluetooth: true, online: true })
	expect(screen.queryByText(label)).toBeNull()
})

// #567: any of my devices changes another one's face, on that device's page.
describe('Face of another of my devices', () => {
	const synced = {
		name: 'Phone',
		protocol: 2,
		faceSynced: true,
		photo: 'data:image/png;base64,Zm94',
	}

	it('changes that device and says so when it fails', async () => {
		const setDeviceFace = vi
			.fn()
			.mockRejectedValue({ kind: 'invalid', message: 'disk full' })
		await openDetail(synced, { setDeviceFace })
		fireEvent.click(screen.getByRole('button', { name: 'Remove photo' }))
		await act(async () => {})
		expect(setDeviceFace).toHaveBeenCalledWith('a', '', '')
		expect(screen.getAllByText(/Couldn't change the face/)).not.toHaveLength(0)
	})

	it('says a new face waits for a device that is off', async () => {
		await openDetail({ ...synced, faceWaiting: true })
		expect(screen.getByRole('status').textContent).toMatch(
			/Phone isn't connected. Its new face arrives/
		)
	})

	it.each<[string, Partial<Contact>]>([
		['an older version', { ...synced, faceSynced: false, protocol: 1 }],
		['a device never met', { faceSynced: false, lastSeenMs: null }],
		['a person', { ...synced, kind: 'person' }],
	])('offers nothing for %s', async (_, device) => {
		await openDetail(device)
		expect(screen.queryByRole('button', { name: 'Pick a face' })).toBeNull()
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
