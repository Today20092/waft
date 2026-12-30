import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Drawer, DrawerPopup, DrawerTitle } from '@/components/ui/drawer'

// A sheet left open by one test would wait behind the next test's.
afterEach(cleanup)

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

// One sheet that swaps itself for another in a single render, like
// "See what's sent" on the usage card.
function Swap() {
	const [second, setSecond] = useState(false)
	return (
		<>
			<Drawer open={!second}>
				<DrawerPopup>
					<DrawerTitle>First</DrawerTitle>
					<button type="button" onClick={() => setSecond(true)}>
						Next
					</button>
				</DrawerPopup>
			</Drawer>
			<Drawer open={second} onOpenChange={(o) => !o && setSecond(false)}>
				<DrawerPopup>
					<DrawerTitle>Second</DrawerTitle>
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

	it('a sheet opened as another closes stays open', async () => {
		// Browsers land a back a moment later, after any pushState made meanwhile;
		// jsdom drops it, so play the browser's part.
		const back = vi.spyOn(history, 'back').mockImplementation(() => {
			setTimeout(() => {
				const state = { waftSheet: (history.state?.waftSheet ?? 1) - 1 }
				history.replaceState(state, '')
				window.dispatchEvent(new PopStateEvent('popstate', { state }))
			}, 5)
		})
		const wait = (ms: number) =>
			act(() => new Promise((r) => setTimeout(r, ms)))
		await wait(350) // let an earlier test's back settle
		const base = history.state?.waftSheet ?? 0
		render(<Swap />)
		act(() => screen.getByText('Next').click())
		await wait(50)
		expect(screen.getByText('Second')).toBeTruthy()
		expect(history.state?.waftSheet).toBe(base + 1)
		back.mockRestore()
	})
})
