import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { IncomingRequestSheet } from './IncomingRequestSheet'

const request = {
	sender: { name: 'Sam' },
	title: 'Trip',
	totalSize: 0,
	savesTo: 'Downloads',
}

describe('an incoming offer', () => {
	afterEach(cleanup)

	it('says when the sender is not a contact', () => {
		render(
			<IncomingRequestSheet
				request={{ ...request, unverified: true }}
				onRespond={() => {}}
			/>
		)
		expect(screen.queryByText(/Not in your contacts/)).not.toBeNull()
	})

	it('does not for a contact', () => {
		render(<IncomingRequestSheet request={request} onRespond={() => {}} />)
		expect(screen.queryByText('Sam wants to send you files')).not.toBeNull()
		expect(screen.queryByText('Trip')).not.toBeNull()
		expect(screen.queryByText(/Not in your contacts/)).toBeNull()
	})
})
