import { act, cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { SenderProvider } from '@/components/sender/SenderProvider'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type { HistoryEntry, Route, TransferOutcome } from '@/core/types'
import { HistoryPage } from './history'

/** One send to Sam that ended with `outcome`. */
const row = (
	id: string,
	outcome: TransferOutcome,
	route: Route | null = null
): HistoryEntry => ({
	id,
	direction: 'send',
	items: [{ name: `${id}.txt`, size: 1 }],
	recipients: [{ kind: 'contact', id: 'sam' }],
	route,
	outcome,
	startedAtMs: 0,
	finishedAtMs: 0,
	sources: [],
	savedTo: null,
	peerName: 'Sam',
	missed: [],
})

async function showing(rows: HistoryEntry[]) {
	const client = {
		onEvent: () => () => {},
		onExternalItems: () => () => {},
		takeExternalItems: async () => ({ items: [], to: null }),
		listHistory: async () => rows,
		listContacts: async () => [],
		listNearby: async () => [],
		listOutbox: async () => [],
		listTransfers: async () => [],
	} as unknown as WaftClient
	render(
		<MemoryRouter>
			<CoreProvider client={client}>
				<TransfersProvider>
					<SenderProvider>
						<HistoryPage />
					</SenderProvider>
				</TransfersProvider>
			</CoreProvider>
		</MemoryRouter>
	)
	await act(async () => {})
}

describe('History rows', () => {
	afterEach(cleanup)

	it('reads a "no" from the typed outcome, direct or held', async () => {
		await showing([
			row('direct', { kind: 'declined' }),
			row('held', { kind: 'declined' }, 'held'),
		])
		expect(screen.getAllByText(/^Declined/)).toHaveLength(2)
	})
})
