import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import type { WaftClient } from '@/core'
import { CoreProvider } from '@/core/react'
import { ShareLink } from './ShareLink'

afterEach(cleanup)

it('says when the link stops working', () => {
	const at = new Date(2026, 11, 2, 15, 30).getTime()
	render(
		<CoreProvider client={{} as WaftClient}>
			<ShareLink url="waft://receive#x" expiresAtMs={at} />
		</CoreProvider>
	)
	const time = new Date(at).toLocaleString(undefined, {
		dateStyle: 'medium',
		timeStyle: 'short',
	})
	expect(screen.getByText(`Expires ${time}`)).toBeTruthy()
})
