import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import { Segmented } from './Segmented'

afterEach(cleanup)

// A thumb per option animates from its old screen position, so it flew across
// the screen when a sheet changed height. One thumb in the track can't.
it('keeps one thumb in the track when the choice changes', () => {
	const at = (value: 'link' | 'code') => (
		<Segmented
			value={value}
			options={['link', 'code'] as const}
			label={(v) => v}
			onChange={() => {}}
		/>
	)
	const { rerender } = render(at('link'))
	const thumb = () => screen.getByRole('group').querySelector(':scope > span')
	const first = thumb()
	expect(first).toBeTruthy()
	rerender(at('code'))
	expect(thumb()).toBe(first)
	expect(screen.getByRole('button', { pressed: true }).textContent).toBe('code')
})
