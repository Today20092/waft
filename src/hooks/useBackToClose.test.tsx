import { act, render, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it } from 'vitest'
import { Drawer, DrawerPopup, DrawerTitle } from '@/components/ui/drawer'

function Sheet({ busy = false }: { busy?: boolean }) {
	const [open, setOpen] = useState(true)
	return (
		<>
			<p>{open ? 'open' : 'closed'}</p>
			<Drawer open={open} onOpenChange={(o) => !busy && setOpen(o)}>
				<DrawerPopup>
					<DrawerTitle>Sheet</DrawerTitle>
				</DrawerPopup>
			</Drawer>
		</>
	)
}

describe('back closes the open sheet', () => {
	it('closes on back and leaves the page where it was', async () => {
		const before = history.length
		render(<Sheet />)
		expect(history.length).toBe(before + 1)
		act(() => history.back())
		await waitFor(() => expect(screen.getByText('closed')).toBeTruthy())
		expect(location.pathname).toBe('/')
	})

	it('a sheet that refuses to close stays open and keeps its back entry', async () => {
		render(<Sheet busy />)
		act(() => history.back())
		await waitFor(() => expect(history.state?.waftSheet).toBe(1))
		expect(screen.getByText('open')).toBeTruthy()
	})
})
