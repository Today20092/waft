import { expect, test } from 'vitest'
import type {
	HistoryEntry,
	OutboxEntry,
	Placed,
	TransferStatus,
} from '@/core/types'
import cases from './activity.cases.json'
import { placedFrom } from './activity-fixture'

// The same cases as `place` in `crates/waft-core/src/activity.rs`: the rows
// the screen tests are given are the rows the core would say.
test.each(cases)('$name', ({ transfers, outbox, records, asking, rows }) => {
	const placed = placedFrom({
		transfers: transfers as TransferStatus[],
		outbox: outbox as OutboxEntry[],
		records: records as HistoryEntry[],
		asking,
	})
	expect(placed).toEqual(rows as Placed[])
})
