import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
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
				onUndo={() => {}}
			/>
		)
		expect(screen.queryByText(/Not in your contacts/)).not.toBeNull()
	})

	it('does not for a contact', () => {
		render(
			<IncomingRequestSheet
				request={request}
				onRespond={() => {}}
				onUndo={() => {}}
			/>
		)
		expect(screen.queryByText('Sam wants to send you files')).not.toBeNull()
		expect(screen.queryByText('Trip')).not.toBeNull()
		expect(screen.queryByText(/Not in your contacts/)).toBeNull()
	})

	it('once declined, says so aloud and offers only Undo, focused', () => {
		const onUndo = vi.fn()
		render(
			<IncomingRequestSheet
				request={{ ...request, declined: true }}
				onRespond={() => {}}
				onUndo={onUndo}
			/>
		)
		expect(screen.getByRole('status').textContent).toBe(
			'You declined Trip. Sam is told in a few seconds.'
		)
		expect(screen.queryByRole('button', { name: 'Accept' })).toBeNull()
		const undo = screen.getByRole('button', { name: 'Undo' })
		expect(document.activeElement).toBe(undo)
		fireEvent.click(undo)
		expect(onUndo).toHaveBeenCalledOnce()
	})

	it('left for the device it is for, does not say the sender is told', () => {
		render(
			<IncomingRequestSheet
				request={{ ...request, insteadOf: 'Sam’s tablet', declined: true }}
				onRespond={() => {}}
				onUndo={() => {}}
			/>
		)
		expect(screen.getByRole('status').textContent).toBe(
			'It keeps waiting for Sam’s tablet.'
		)
		expect(screen.queryByText(/told|Declined/)).toBeNull()
		expect(screen.getByText('Left for Sam’s tablet')).toBeTruthy()
	})
})
