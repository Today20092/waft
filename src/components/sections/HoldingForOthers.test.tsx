import {
	act,
	cleanup,
	fireEvent,
	render,
	renderHook,
	screen,
} from '@testing-library/react'
import type { ReactNode } from 'react'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { CoreEvent, Holding } from '@/core/types'
import { useHistoryActivity } from '@/hooks/useActivity'
import { withActivity } from '@/lib/activity-fixture'
import { HoldingForOthers } from './HoldingForOthers'

const held = (id: string, forDevice: string, copies: string[] = []) => ({
	id,
	fromDevice: 'sam',
	forDevice,
	size: 2 ** 20,
	expiresAtMs: 0,
	group: 'contacts' as const,
	copies,
})
const holding = (more: Partial<Holding> = {}): Holding => ({
	available: true,
	items: [],
	usedBytes: 0,
	maxLimitBytes: null,
	folderMissing: false,
	...more,
})

/** A client whose holding answer can change; `emit` sends a core event. */
function fakeCore(first: Holding, outbox: object[] = []) {
	let now = first
	const listeners = new Set<(e: CoreEvent) => void>()
	const client = {
		onEvent: (l: (e: CoreEvent) => void) => {
			listeners.add(l)
			return () => listeners.delete(l)
		},
		getSettings: async () => ({}),
		listOutbox: async () => outbox,
		listHistory: async () => [],
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		// Sam shared his laptop with me; I'm not paired with it.
		listContacts: async () => [
			{
				id: 'sam',
				name: 'Sam',
				kind: 'person',
				devices: [{ id: 'sams-laptop', name: 'Sam’s laptop' }],
			},
		],
		holding: vi.fn(async () => now),
		dropHeld: vi.fn(async () => {}),
	}
	const set = async (next: Holding) => {
		now = next
		await act(async () => {
			for (const l of listeners)
				l({ kind: 'held', data: next.items } as CoreEvent)
		})
	}
	const wrapper = ({ children }: { children: ReactNode }) => (
		<MemoryRouter initialEntries={['/history']}>
			<CoreProvider client={withActivity(client) as unknown as WaftClient}>
				<Routes>
					<Route path="/history" element={children} />
					<Route path="/settings/holding" element={<p>Holding settings</p>} />
				</Routes>
			</CoreProvider>
		</MemoryRouter>
	)
	return { client, set, wrapper }
}

async function show(first: Holding) {
	const core = fakeCore(first)
	render(<HoldingForOthers />, { wrapper: core.wrapper })
	await act(async () => {})
	return core
}

const title = () =>
	screen.queryByRole('heading', { name: /Holding for others/ })

describe("History's Holding for others", () => {
	afterEach(cleanup)

	it('shows nothing where this device never holds', async () => {
		await show(holding({ available: false, items: [held('a', 'sams-laptop')] }))
		expect(title()).toBeNull()
	})

	it('shows nothing while nothing is held', async () => {
		await show(holding())
		expect(title()).toBeNull()
	})

	it('names who each send is from and for, with a total', async () => {
		await show(holding({ items: [held('a', 'sams-laptop', ['sam'])] }))
		expect(title()?.textContent).toBe('Holding for others · 1 send · 1.0 MB')
		expect(screen.getByText('From Sam for Sam’s laptop')).not.toBeNull()
		expect(screen.getByText('A copy is also on Sam')).not.toBeNull()
	})

	it('follows held sends as they come and go', async () => {
		const { set } = await show(holding())
		await set(holding({ items: [held('a', 'sams-laptop'), held('b', 'x')] }))
		expect(title()?.textContent).toContain('2 sends')
		await set(holding())
		expect(title()).toBeNull()
	})

	it('drops the one send asked for, for that device', async () => {
		const { client } = await show(
			holding({ items: [held('a', 'sams-laptop'), held('a', 'sam')] })
		)
		fireEvent.click(
			screen.getByRole('button', { name: 'Drop the send from Sam for Sam' })
		)
		expect(client.dropHeld).toHaveBeenCalledExactlyOnceWith('a', 'sam')
	})

	it('warns when the held folder is missing', async () => {
		await show(holding({ folderMissing: true, items: [held('a', 'sam')] }))
		expect(screen.getByText('Held folder unavailable')).not.toBeNull()
	})

	it('opens the holding settings', async () => {
		await show(holding({ items: [held('a', 'sam')] }))
		fireEvent.click(
			screen.getByRole('button', { name: 'Manage holding settings' })
		)
		expect(screen.getByText('Holding settings')).not.toBeNull()
	})
})

describe('The History tab count', () => {
	const waiting = (id: string, alongside = false) => ({
		id,
		contact: 'sam',
		items: [],
		state: { kind: 'waiting' },
		alongside,
	})

	it('adds held sends to waiting ones, leaving standby copies out', async () => {
		const { wrapper } = fakeCore(
			holding({ items: [held('a', 'sam'), held('b', 'sam')] }),
			[waiting('1'), waiting('2', true)]
		)
		const { result } = renderHook(useHistoryActivity, { wrapper })
		await act(async () => {})
		expect(result.current).toEqual({ history: 3, attention: 0 })
	})

	it('counts only waiting sends where this device never holds', async () => {
		const { wrapper } = fakeCore(
			holding({ available: false, items: [held('a', 'sam')] }),
			[waiting('1')]
		)
		const { result } = renderHook(useHistoryActivity, { wrapper })
		await act(async () => {})
		expect(result.current).toEqual({ history: 1, attention: 0 })
	})
})
