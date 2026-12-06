import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { type CoreEvent, CoreProvider, type WaftClient } from '@/core'
import { UsageConsent } from './UsageCount'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
}))

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))

function entry(kind: 'completed' | 'failed') {
	return {
		id: 't1',
		direction: 'send',
		items: [],
		recipients: [],
		route: 'direct',
		outcome:
			kind === 'completed'
				? { kind }
				: { kind, error: { kind: 'network', reason: 'x' } },
		startedAtMs: 0,
		finishedAtMs: 0,
		sources: [],
		savedTo: null,
		peerName: null,
		missed: [],
	}
}

function setup(outcomes: ('completed' | 'failed')[]) {
	let usageCounts: boolean | null = null
	const listeners = new Set<(event: CoreEvent) => void>()
	const patchSettings = vi.fn(async (patch: { usageCounts: boolean }) => {
		usageCounts = patch.usageCounts
		const settings = { usageCounts }
		for (const l of listeners)
			l({ kind: 'settings', data: settings } as unknown as CoreEvent)
		return settings
	})
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		getSettings: async () => ({ usageCounts }),
		listHistory: async () => outcomes.map(entry),
		patchSettings,
	} as unknown as WaftClient
	const view = () =>
		render(
			<CoreProvider client={client}>
				<UsageConsent />
			</CoreProvider>
		)
	return { view, patchSettings }
}

describe('UsageConsent', () => {
	afterEach(cleanup)

	it('waits for a completed transfer', async () => {
		setup(['failed']).view()
		await wait(0)
		expect(screen.queryByText('Help keep Waft working?')).toBeNull()
	})

	it('asks once after a completed transfer, then never again', async () => {
		const { view, patchSettings } = setup(['completed'])
		view()
		expect(await screen.findByText('Help keep Waft working?')).toBeTruthy()
		expect(
			screen.getByText('Send a tiny anonymous count once a day.')
		).toBeTruthy()
		expect(screen.getByRole('button', { name: "See what's sent" })).toBeTruthy()

		fireEvent.click(screen.getByRole('button', { name: 'Allow' }))
		expect(patchSettings).toHaveBeenCalledWith({ usageCounts: true })
		await wait(0)
		expect(screen.queryByText('Help keep Waft working?')).toBeNull()

		// A later launch: the answer is saved, so the card stays away.
		cleanup()
		view()
		await wait(0)
		expect(screen.queryByText('Help keep Waft working?')).toBeNull()
	})
})
