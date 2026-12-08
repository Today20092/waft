import { expect, test } from 'vitest'
import { holdingPicture, toGb } from './HoldingSettings'

test('the picture follows the switches', () => {
	expect(holdingPicture(false, false)).toBeNull()
	expect(holdingPicture(true, false)?.[0]).toBe('holding.pictureFromMine')
	expect(holdingPicture(false, true)?.[2]).toBe('holding.pictureToAnyone')
	expect(holdingPicture(true, true)?.[1]).toBe('holding.pictureHolds')
	expect(holdingPicture(true, false, true)?.[1]).toBe('holding.pictureHoldsNow')
	// Right away is for my devices only: a contact's send still waits.
	expect(holdingPicture(false, true, true)?.[1]).toBe('holding.pictureHolds')
})

test('sizes read in GB', () => {
	expect(toGb(10 * 2 ** 30)).toBe(10)
	expect(toGb(2.14 * 2 ** 30)).toBe(2.1)
})
