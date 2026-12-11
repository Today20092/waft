// @vitest-environment node
import { expect, test } from 'vitest'
import { sharedNumbers } from './check-adrs.mjs'

test('finds ADRs that share a number, and counts one file seen twice once', () => {
	expect(
		sharedNumbers(['0002-b.md', '0001-a.md', '0002-c.md', '0001-a.md', 'x.md'])
	).toEqual([['0002-b.md', '0002-c.md']])
})
