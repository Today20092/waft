import { expect, test } from 'vitest'
import type { RecipientResult } from '@/core/bindings'
import { deliveryText, outcomeParts } from './outcome'
import cases from './outcomes.cases.json'

// The same cases as `crates/waft-core/src/notify/wording.rs`.
test.each(cases)('a send is summed up as $parts', ({ results, parts }) => {
	expect(outcomeParts(results as RecipientResult[])).toEqual(parts)
})

test("a recipient's own row names its delivery, not the whole send", () => {
	expect(deliveryText({ delivery: 'delivered', items: null })).toBe('Delivered')
})
