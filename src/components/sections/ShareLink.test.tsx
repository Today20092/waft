import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import { ShareLink } from './ShareLink'

afterEach(cleanup)

it('says when the link stops working', () => {
	const at = new Date(2026, 11, 2, 15, 30).getTime()
	render(<ShareLink url="waft://receive#x" expiresAtMs={at} />)
	const time = new Date(at).toLocaleString(undefined, {
		dateStyle: 'medium',
		timeStyle: 'short',
	})
	expect(screen.getByText(`Expires ${time}`)).toBeTruthy()
})
