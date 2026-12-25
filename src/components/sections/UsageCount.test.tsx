import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { type CoreEvent, CoreProvider, type WaftClient } from '@/core'
import { UsageConsent } from './UsageCount'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
}))

// Node's own `localStorage` hides jsdom's; give the ask a plain one.
const store = new Map<string, string>()
vi.stubGlobal('localStorage', {
	getItem: (key: string) => store.get(key) ?? null,
	setItem: (key: string, value: string) => store.set(key, value),
})

let loads = 0
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))
const TITLE = 'Share whether your sends work?'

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

/** One device: its settings and history outlive each launch. */
function device(outcomes: ('completed' | 'failed')[]) {
	let usageCounts: boolean | null = null
	const listeners = new Set<(event: CoreEvent) => void>()
	const emit = (event: unknown) => {
		for (const l of listeners) l(event as CoreEvent)
	}
	const patchSettings = vi.fn(async (patch: { usageCounts: boolean }) => {
		usageCounts = patch.usageCounts
		const settings = { usageCounts }
		emit({ kind: 'settings', data: settings })
		return settings
	})
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		getSettings: async () => ({ usageCounts }),
		listHistory: async () => outcomes.map(entry),
		usagePreview: async () => ({
			ok: 3,
			failed: 1,
			delivered_1m: 1,
			delivered_7d: 2,
			undelivered: 0,
			via_holder: 1,
		}),
		patchSettings,
	} as unknown as WaftClient

	/** A fresh app start: a new page load time. */
	const launch = async (path = '/') => {
		cleanup()
		vi.spyOn(performance, 'timeOrigin', 'get').mockReturnValue(++loads)
		render(
			<MemoryRouter initialEntries={[path]}>
				<CoreProvider client={client}>
					<UsageConsent />
				</CoreProvider>
			</MemoryRouter>
		)
		await wait(0)
	}
	const finish = () => {
		outcomes.push('completed')
		emit({ kind: 'history', data: outcomes.map(entry) })
	}
	return { launch, finish, patchSettings }
}

describe('UsageConsent', () => {
	beforeEach(() => store.clear())
	afterEach(cleanup)

	it('waits for a completed transfer', async () => {
		const { launch } = device(['failed'])
		await launch()
		await launch()
		expect(screen.queryByText(TITLE)).toBeNull()
	})

	it('asks at the next launch, not in the one where the first send finished', async () => {
		const { launch, finish, patchSettings } = device([])
		await launch()
		finish()
		await wait(0)
		// A second send re-renders the same launch: still no ask.
		finish()
		await wait(0)
		expect(screen.queryByText(TITLE)).toBeNull()

		await launch()
		expect(await screen.findByText(TITLE)).toBeTruthy()
		expect(
			await screen.findByText('Today so far: 3 finished, 1 failed')
		).toBeTruthy()
		expect(
			screen.getByRole('button', { name: "See exactly what's sent" })
		).toBeTruthy()

		fireEvent.click(screen.getByRole('button', { name: 'Share' }))
		expect(patchSettings).toHaveBeenCalledWith({ usageCounts: true })
		await wait(0)
		expect(screen.queryByText(TITLE)).toBeNull()

		// Answered: later launches stay quiet.
		await launch()
		expect(screen.queryByText(TITLE)).toBeNull()
	})

	it("shows how sends that had to wait arrived in what's sent", async () => {
		const { launch } = device(['completed'])
		await launch()
		await launch()
		fireEvent.click(
			await screen.findByRole('button', { name: "See exactly what's sent" })
		)
		expect(
			await screen.findByText(
				'1 arrived within 1 minute, 2 within 7 days, 1 went through a holder'
			)
		).toBeTruthy()
	})

	it('asks only on the home screen', async () => {
		const { launch } = device(['completed'])
		await launch('/settings')
		await launch('/settings')
		expect(screen.queryByText(TITLE)).toBeNull()
		await launch('/')
		expect(await screen.findByText(TITLE)).toBeTruthy()
	})
})
