import { act, render, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { Drawer, DrawerPopup, DrawerTitle } from '@/components/ui/drawer'

// jsdom lays nothing out, so the test says how tall the sheet is.
let height = 200

// The step is kept below the popup, as the sheets with a form keep theirs.
function Steps() {
	const [step, setStep] = useState(1)
	return (
		<button type="button" onClick={() => setStep((s) => s + 1)}>
			Step {step}
		</button>
	)
}

afterEach(() => {
	vi.unstubAllGlobals()
	vi.restoreAllMocks()
	Reflect.deleteProperty(HTMLElement.prototype, 'animate')
})

it('a sheet whose content changes step moves to its new height', async () => {
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			disconnect() {}
		}
	)
	vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(
		() => height
	)
	const animate = vi.fn((_frames: unknown, _timing: unknown) => ({
		cancel() {},
	}))
	Object.assign(HTMLElement.prototype, { animate })
	render(
		<Drawer open>
			<DrawerPopup>
				<DrawerTitle>Sheet</DrawerTitle>
				<Steps />
			</DrawerPopup>
		</Drawer>
	)
	const next = await screen.findByRole('button', { name: 'Step 1' })

	// New words at the same height: nothing to move.
	act(() => next.click())
	await screen.findByRole('button', { name: 'Step 2' })
	await act(async () => {})
	expect(animate).not.toHaveBeenCalled()

	height = 320
	act(() => next.click())
	await waitFor(() => expect(animate).toHaveBeenCalledTimes(1))
	expect(animate.mock.calls[0]?.[0]).toMatchObject({
		height: ['200px', '320px'],
	})
})
