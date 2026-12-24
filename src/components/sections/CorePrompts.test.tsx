import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { MemoryRouter, useLocation } from 'react-router-dom'
import { afterEach, expect, it, vi } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { CorePrompts } from './CorePrompts'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
}))
afterEach(cleanup)

const offer = (id: string) => ({
	id,
	from: 'sam',
	items: [{ name: `${id}.mp4`, size: 1 }],
	sender: null,
	insteadOf: null,
	dropFolder: null,
	declined: false,
})

function Where() {
	const { pathname, state } = useLocation()
	return <output>{`${pathname} ${state?.row ?? ''}`}</output>
}

async function asked(...ids: string[]) {
	const respondToOffer = vi.fn(async () => null)
	const client = {
		onEvent: () => () => {},
		questions: async () => ({
			offers: ids.map(offer),
			pairRequests: [],
			conflicts: [],
		}),
		listContacts: async () => [],
		listNearby: async () => [],
		getSettings: async () => ({ downloadDir: { kind: 'default' } }),
		respondToOffer,
	} as unknown as WaftClient
	render(
		<MemoryRouter initialEntries={['/settings']}>
			<CoreProvider client={client}>
				<CorePrompts />
				<Where />
			</CoreProvider>
		</MemoryRouter>
	)
	await act(async () => {})
	return respondToOffer
}
const where = () => document.querySelector('output')?.textContent

it('shows the receive once its offer is accepted', async () => {
	const respond = await asked('one')
	fireEvent.click(screen.getByRole('button', { name: 'Accept' }))
	expect(respond).toHaveBeenCalledExactlyOnceWith('one', true)
	await waitFor(() => expect(where()).toBe('/history one'))
})

it('asks about the next offer first, and stays put when one is put off', async () => {
	await asked('one', 'two')
	fireEvent.click(screen.getByRole('button', { name: 'Accept' }))
	await waitFor(() => expect(screen.getByText('two.mp4')).toBeTruthy())
	fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
	await act(async () => {})
	expect(where()).toBe('/settings ')
})
