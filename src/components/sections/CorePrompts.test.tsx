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
import type { CoreEvent } from '@/core/types'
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

async function asked(ids: string[], shell: Partial<WaftClient> = {}) {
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
		...shell,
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
	const respond = await asked(['one'])
	fireEvent.click(screen.getByRole('button', { name: 'Accept' }))
	expect(respond).toHaveBeenCalledExactlyOnceWith('one', true)
	await waitFor(() => expect(where()).toBe('/history one'))
})

it('asks about the next offer first, and stays put when one is put off', async () => {
	await asked(['one', 'two'])
	fireEvent.click(screen.getByRole('button', { name: 'Accept' }))
	await waitFor(() => expect(screen.getByText('two.mp4')).toBeTruthy())
	fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
	await act(async () => {})
	expect(where()).toBe('/settings ')
})

it('opens the accepted receive after a question that came meanwhile, not under it', async () => {
	const listeners = new Set<(event: CoreEvent) => void>()
	let accepted!: (done: null) => void
	const questions = (...ids: string[]) => ({
		offers: ids.map(offer),
		pairRequests: [],
		conflicts: [],
	})
	await asked(['one'], {
		onEvent: (listener) => {
			listeners.add(listener)
			return () => void listeners.delete(listener)
		},
		respondToOffer: () => new Promise((resolve) => (accepted = resolve)),
	})
	fireEvent.click(screen.getByRole('button', { name: 'Accept' }))
	act(() => {
		const event = { kind: 'questions', data: questions('two') } as CoreEvent
		for (const listener of listeners) listener(event)
	})
	await waitFor(() => expect(screen.getByText('two.mp4')).toBeTruthy())
	await act(async () => accepted(null))
	// Longer than the closed question's back takes to land.
	await act(() => new Promise((r) => setTimeout(r, 400)))
	expect(where()).toBe('/settings ')

	fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
	await waitFor(() => expect(where()).toBe('/history one'))
})
