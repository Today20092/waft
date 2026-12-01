import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { PairRequestSheet } from './PairRequestSheet'

describe('confirming a pairing this device started', () => {
	afterEach(cleanup)

	it('asks whether the codes match, not whether to accept a stranger', () => {
		const respond = vi.fn()
		render(
			<PairRequestSheet
				request={{ who: { name: 'Alpha' }, code: '123 456', outgoing: true }}
				onRespond={respond}
			/>
		)
		expect(
			screen.queryByRole('img', { name: 'Code 1 2 3 4 5 6' })
		).not.toBeNull()
		expect(screen.queryByText('Add Alpha?')).not.toBeNull()
		expect(screen.queryByText('Alpha wants to add you')).toBeNull()
		expect(screen.queryByRole('button', { name: 'Cancel' })).not.toBeNull()

		fireEvent.click(screen.getByRole('button', { name: 'Codes match' }))
		expect(respond).toHaveBeenCalledWith(true)
	})
})
