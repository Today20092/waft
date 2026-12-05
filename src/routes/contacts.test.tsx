import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { ContactsPage } from './contacts'

const contact = (id: string, name: string, kind: 'myDevice' | 'person') => ({
	id,
	name,
	kind,
	trusted: false,
	blocked: false,
	pairedAtMs: 0,
	online: true,
})

async function openPeople(contacts: ReturnType<typeof contact>[]) {
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({ theme: 'system', accent: 'periwinkle' }),
		listContacts: async () => contacts,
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

afterEach(cleanup)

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
